use std::{any::Any, rc::Rc, sync::Arc};

use ahash::AHashSet;
use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use data_core::translation::LocalTranslationService;
use i18n::locale::Locale;
use market_model::{
    error::MarketError,
    instrument::{InstrumentSelection, ListingKey},
    ports::MarketDataSource,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionLegRef, PredictionMarket,
        PredictionOracleStatus, PredictionRange, aggregate_oracle_status,
    },
    venue::{CapabilityId, VenueId, VenueMask, venues_supporting_mask},
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::feedback::{ToastItem, ToastTone},
    kit::icon::IconName,
    math::{LogicalPoint, clamp_f32, clamp_f64, px},
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{
        InstrumentCapabilitySpec, InstrumentRole, SoundCueDescriptor, WidgetCategory,
        WidgetDescriptor,
    },
    follow::FollowOutcome,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabSlot, InstrumentTabs, InstrumentTabsConfig,
        InstrumentTabsOptions, InstrumentTabsWarm,
    },
    persistence::{TabId, WidgetConfigSchemaVersion},
    services::{LanguageState, VenueHostRequest, WidgetHost},
    status::{FailureSpec, LocalizedText, WidgetStatusState, venue_waiting_notice},
    tab_strip::PaneTabStrip,
};

use crate::{
    clock::{PredictionClock, SystemPredictionClock},
    config::{
        ChartMode, MAX_PINNED_MARKETS, PinToggleResult, PredictionMarketTabConfig, SubPanelDock,
        SubPanelTab, WidgetMode,
    },
    distribution::{ImpliedDistribution, detect_implied_distribution},
    math::format_odds,
    quant::{compute_headline_price, compute_implied_apy, compute_overround},
    scene::{
        BaseScene, BaseSceneOptions, PredictionSceneScratch, RangeRulerAnchor, RangeRulerEval,
        SeriesSceneInput, build_base_scene, build_distribution_scene, evaluate_hover,
    },
    service::{PredictionMarketService, PredictionServiceEvent, TranslationFailureKind},
    store::{
        DEFAULT_BOOK_WINDOW_ROWS, GroupedBookSnapshot, PredictionBookEngine, PredictionMarketWarm,
        ScannerStore, SeriesStore, TradeTapeRing, TranslationCache, VenueScannerStatus,
        primary_leg_of_market,
    },
    view::{
        actions::{
            ActionSink, NarrowViewTab, TelemetrySnapshot, ViewAction, new_action_sink,
            record_base_chart_build, record_hover_update, telemetry_base_chart_builds,
            telemetry_hover_updates, telemetry_scanner_mounts, telemetry_series_clones,
            telemetry_snapshot, telemetry_subpanel_mounts, telemetry_toolbar_rebuilds,
        },
        book::BookOverlayState,
        chart_surface::{ChartOverlayState, ChartSurface, LegendChipInfo},
        chrome::{ChromeView, SummaryStripData},
        scanner::ScannerView,
        subpanel::SubPanelContainer,
    },
    viewport::{BreakpointTier, ChartViewport, compute_safe_plot_rect},
};

pub const WIDGET_ID: WidgetId = WidgetId::new_static("kytrix.prediction_market");
pub const CUE_WHALE_TRADE: SoundCueId = SoundCueId::new("widget.prediction_market.cue.whale_trade");
pub const PREDICTION_MARKET_SOUND_CUES: &[SoundCueDescriptor] = &[SoundCueDescriptor {
    cue_id: CUE_WHALE_TRADE,
    label_key: "widget.prediction_market.cue.whale_trade",
    default_preset: SoundPresetId::new("sonar_lock"),
    priority: AudioPriority::High,
}];

const WHALE_CUE_COOLDOWN_MS: i64 = 250;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirtyFlags(u32);

impl DirtyFlags {
    const NONE: Self = Self(0);
    const TOOLBAR: Self = Self(1 << 0);
    const SUMMARY: Self = Self(1 << 1);
    const SCANNER: Self = Self(1 << 2);
    const BASE_CHART: Self = Self(1 << 3);
    const HOVER_CHART: Self = Self(1 << 4);
    const HOVER_CURSOR_Y: Self = Self(1 << 5);
    const RULER_ONLY: Self = Self(1 << 6);
    const SUBPANEL_LAYOUT: Self = Self(1 << 7);
    const OUTCOMES: Self = Self(1 << 8);
    const BOOK: Self = Self(1 << 9);
    const DEPTH: Self = Self(1 << 10);
    const TRADES: Self = Self(1 << 11);
    const RULES: Self = Self(1 << 12);
    const STREAMS: Self = Self(1 << 13);
    const LEGEND: Self = Self(1 << 14);
    const ALL: Self = Self((1 << 15) - 1);

    const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    const fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for DirtyFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for DirtyFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

enum PendingTabOp {
    OpenInNewTab(InstrumentSelection),
    OpenInCurrentTab(InstrumentSelection),
    PublishFollowOnly(InstrumentSelection),
}

struct PredictionMarketBody {
    chrome: ChromeView,
    scanner_slot: NodeId,
    monitor_slot: NodeId,
    scanner_view: Option<ScannerView>,
    subpanel: Option<SubPanelContainer>,
    chart: Option<ChartSurface>,
    actions: ActionSink,
    actions_scratch: Vec<ViewAction>,
    clock: Arc<dyn PredictionClock>,
    service: PredictionMarketService,
    scanner: ScannerStore,
    series: SeriesStore,
    book: PredictionBookEngine,
    book_snapshot: GroupedBookSnapshot,
    trades: TradeTapeRing,
    viewport: ChartViewport,
    translations: TranslationCache,
    event_detail: Option<PredictionEventDetail>,
    cached_dist: Option<ImpliedDistribution>,
    cached_base_scene: Option<BaseScene>,
    scene_scratch: PredictionSceneScratch,
    events_scratch: Vec<PredictionServiceEvent>,
    hidden_legs: AHashSet<PredictionLegRef>,
    hovered_legend_leg: Option<PredictionLegRef>,
    hover_local: Option<(f32, f32)>,
    last_hover_snapped_ts: Option<i64>,
    hover_active: bool,
    ruler_anchor: Option<RangeRulerAnchor>,
    ruler_eval: Option<RangeRulerEval>,
    xaxis_stretch_bounds: Option<(f64, f64)>,
    projected_book_price: Option<f64>,
    body_width: f32,
    body_height: f32,
    narrow_tab: NarrowViewTab,
    dirty: DirtyFlags,
    seen_venue_gen: u64,
    last_countdown_sec: i64,
    last_whale_cue_ms: Option<i64>,
    series_loading: bool,
    series_error: Option<SmolStr>,
    book_overlay: BookOverlayState,
    translating: bool,
    tabs_dirty: bool,
    pending_tab_op: Option<PendingTabOp>,
}

pub struct PredictionMarketWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    tabs: InstrumentTabs<PredictionMarketTabConfig, PredictionMarketWarm>,
    body: PredictionMarketBody,
}

impl PredictionMarketWidget {
    pub fn with_clock(
        init: WidgetInit<
            InstrumentTabsConfig<PredictionMarketTabConfig>,
            InstrumentTabsWarm<PredictionMarketWarm>,
        >,
        ctx: &mut WidgetContext<'_>,
        clock: Arc<dyn PredictionClock>,
    ) -> Self {
        let mut body = PredictionMarketBody::mount(init.body_slot, ctx, clock);
        let options = InstrumentTabsOptions {
            widget_id: Self::DESCRIPTOR.id,
            capability: InstrumentCapabilitySpec::new(CapabilityId::PredictionEvents),
            allow_duplicate_instruments: false,
        };
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            options,
            &mut body,
            ctx,
        );
        Self {
            header_slot: init.header_slot,
            body_slot: init.body_slot,
            tabs,
            body,
        }
    }

    pub const fn tabs(&self) -> &InstrumentTabs<PredictionMarketTabConfig, PredictionMarketWarm> {
        &self.tabs
    }

    pub const fn tab_strip(&self) -> &PaneTabStrip {
        self.tabs.strip()
    }

    pub fn active_tab_config(&self) -> Option<&PredictionMarketTabConfig> {
        self.tabs.active_tab().map(|t| &t.config)
    }

    pub fn tab_labels(&self, host: &WidgetHost) -> Vec<SmolStr> {
        self.tabs.tab_labels(&self.body, host)
    }

    pub fn activate_tab_by_id(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.activate_tab_by_id(tab_id, &mut self.body, ctx)
    }

    pub fn add_tab(
        &mut self,
        selection: Option<InstrumentSelection>,
        pinned: bool,
        local_user: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> TabId {
        self.tabs
            .add_tab(selection, pinned, local_user, &mut self.body, ctx)
    }

    pub fn close_tab(&mut self, tab_id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.close_tab(tab_id, &mut self.body, ctx)
    }

    pub fn toolbar_rebuilds(&self) -> u64 {
        telemetry_toolbar_rebuilds()
    }

    pub fn scanner_mounts(&self) -> u64 {
        telemetry_scanner_mounts()
    }

    pub fn subpanel_mounts(&self) -> u64 {
        telemetry_subpanel_mounts()
    }

    pub fn base_chart_builds(&self) -> u64 {
        telemetry_base_chart_builds()
    }

    pub fn hover_updates(&self) -> u64 {
        telemetry_hover_updates()
    }

    pub fn series_clones(&self) -> u64 {
        telemetry_series_clones()
    }

    pub fn telemetry() -> TelemetrySnapshot {
        telemetry_snapshot()
    }

    pub const fn scanner(&self) -> &ScannerStore {
        &self.body.scanner
    }

    pub const fn series(&self) -> &SeriesStore {
        &self.body.series
    }

    pub const fn book_snapshot(&self) -> &GroupedBookSnapshot {
        &self.body.book_snapshot
    }

    pub const fn trades(&self) -> &TradeTapeRing {
        &self.body.trades
    }

    pub const fn viewport(&self) -> &ChartViewport {
        &self.body.viewport
    }

    pub const fn event_detail(&self) -> Option<&PredictionEventDetail> {
        self.body.event_detail.as_ref()
    }

    pub const fn translations(&self) -> &TranslationCache {
        &self.body.translations
    }

    pub const fn toolbar_node(&self) -> NodeId {
        self.body.chrome.toolbar_root()
    }

    pub fn chart_options_button(&self) -> NodeId {
        self.body.chrome.chart_options_button()
    }

    pub fn monitor_scanner_button(&self) -> NodeId {
        self.body.chrome.monitor_scanner_button()
    }

    pub fn range_seg_node(&self) -> NodeId {
        self.body.chrome.range_seg_node()
    }

    pub fn chart_mode_seg_node(&self) -> NodeId {
        self.body.chrome.chart_mode_seg_node()
    }

    pub fn oracle_banner_node(&self) -> NodeId {
        self.body.chrome.oracle_banner_node()
    }

    pub fn summary_root_node(&self) -> NodeId {
        self.body.chrome.summary_root()
    }

    pub fn chart_surface(&self) -> Option<&ChartSurface> {
        self.body.chart.as_ref()
    }

    pub fn scanner_view(&self) -> Option<&ScannerView> {
        self.body.scanner_view.as_ref()
    }

    pub fn subpanel(&self) -> Option<&SubPanelContainer> {
        self.body.subpanel.as_ref()
    }

    pub fn has_pending_service_events(&self) -> bool {
        self.body.service.has_pending()
    }
}

impl Widget for PredictionMarketWidget {
    type Config = InstrumentTabsConfig<PredictionMarketTabConfig>;
    type Warm = InstrumentTabsWarm<PredictionMarketWarm>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WIDGET_ID,
        "widget.names.prediction_market",
        WidgetCategory::Macro,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_description("widget.descriptions.prediction_market")
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::PredictionEvents,
    )))
    .with_min_size(320.0, 260.0)
    .with_sound_cues(PREDICTION_MARKET_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let clock = ctx
            .host
            .service::<dyn PredictionClock>()
            .unwrap_or_else(|| Arc::new(SystemPredictionClock));
        Self::with_clock(init, ctx, clock)
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
        if let Some(op) = self.body.pending_tab_op.take() {
            match op {
                PendingTabOp::OpenInNewTab(sel) => {
                    let _ = self
                        .tabs
                        .add_tab(Some(sel), true, true, &mut self.body, ctx);
                }
                PendingTabOp::OpenInCurrentTab(sel) => {
                    if let Some(tid) = self.tabs.active_tab_id() {
                        let _ =
                            self.tabs
                                .replace_tab_selection(&tid, sel, true, &mut self.body, ctx);
                    }
                }
                PendingTabOp::PublishFollowOnly(sel) => {
                    ctx.publish_follow(sel);
                }
            }
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.retry(&mut self.body, ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_surface_action(action_id, &mut self.body, ctx);
    }

    fn referenced_venues(&self) -> VenueMask {
        let mut mask = self.tabs.referenced_venues();
        for tab in self.tabs.tabs() {
            mask |= tab.config.referenced_venues();
        }
        mask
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
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
    }
}

impl PredictionMarketBody {
    fn mount(
        body_slot: NodeId,
        ctx: &mut WidgetContext<'_>,
        clock: Arc<dyn PredictionClock>,
    ) -> Self {
        let actions = new_action_sink();
        let default_cfg = PredictionMarketTabConfig::default();
        let chrome = ChromeView::mount(
            body_slot,
            &mut ctx.ui,
            &ctx.host.language,
            &default_cfg,
            Rc::clone(&actions),
            ctx.host.dispatcher.clone(),
        );
        let host = chrome.content_host();
        let scanner_slot = ctx.ui.mount_box(
            host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let monitor_slot = ctx.ui.mount_box(
            host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let service = PredictionMarketService::new(
            ctx.host.runtime.clone(),
            ctx.host.dispatcher.clone(),
            Arc::clone(&clock),
        );
        let now_sec = clock.now_ms() / 1_000;
        let vp = ctx.ui.window.viewport();
        Self {
            chrome,
            scanner_slot,
            monitor_slot,
            scanner_view: None,
            subpanel: None,
            chart: None,
            actions,
            actions_scratch: Vec::with_capacity(32),
            clock,
            service,
            scanner: ScannerStore::new(),
            series: SeriesStore::new(),
            book: PredictionBookEngine::new(),
            book_snapshot: GroupedBookSnapshot::default(),
            trades: TradeTapeRing::new(),
            viewport: ChartViewport::default(),
            translations: TranslationCache::new(),
            event_detail: None,
            cached_dist: None,
            cached_base_scene: None,
            scene_scratch: PredictionSceneScratch::default(),
            events_scratch: Vec::with_capacity(32),
            hidden_legs: AHashSet::new(),
            hovered_legend_leg: None,
            hover_local: None,
            last_hover_snapped_ts: None,
            hover_active: false,
            ruler_anchor: None,
            ruler_eval: None,
            xaxis_stretch_bounds: None,
            projected_book_price: None,
            body_width: vp.width.0.max(320.0),
            body_height: vp.height.0.max(260.0),
            narrow_tab: NarrowViewTab::Chart,
            dirty: DirtyFlags::ALL,
            seen_venue_gen: ctx.host.venue_tracker_generation(),
            last_countdown_sec: now_sec,
            last_whale_cue_ms: None,
            series_loading: false,
            series_error: None,
            book_overlay: BookOverlayState::Ready,
            translating: false,
            tabs_dirty: false,
            pending_tab_op: None,
        }
    }

    fn ensure_mode_views(
        &mut self,
        mode: WidgetMode,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
    ) {
        match mode {
            WidgetMode::Scanner => {
                let _ = ctx
                    .ui
                    .window
                    .set_layout_style(self.monitor_slot, LayoutStyle::default().display_none());
                let _ = ctx.ui.window.set_layout_style(
                    self.scanner_slot,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
                if self.scanner_view.is_none() {
                    self.scanner_view = Some(ScannerView::mount(
                        self.scanner_slot,
                        &mut ctx.ui,
                        &ctx.host.language,
                        Rc::clone(&self.actions),
                        ctx.host.dispatcher.clone(),
                    ));
                }
            }
            WidgetMode::Monitor => {
                let _ = ctx
                    .ui
                    .window
                    .set_layout_style(self.scanner_slot, LayoutStyle::default().display_none());
                let _ = ctx.ui.window.set_layout_style(
                    self.monitor_slot,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
                if self.subpanel.is_none() {
                    let sub = SubPanelContainer::mount(
                        self.monitor_slot,
                        &mut ctx.ui,
                        &ctx.host.language,
                        config,
                        Rc::clone(&self.actions),
                        ctx.host.dispatcher.clone(),
                    );
                    let chart = ChartSurface::mount(
                        sub.chart_slot(),
                        &mut ctx.ui,
                        &ctx.host.language,
                        Rc::clone(&self.actions),
                        ctx.host.dispatcher.clone(),
                    );
                    self.subpanel = Some(sub);
                    self.chart = Some(chart);
                }
            }
        }
    }

    fn resolve_target_event(
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
    ) -> Option<PredictionEventRef> {
        if let Some(ev) = &tab.config.event {
            return Some(ev.clone());
        }
        tab.selection.as_ref().map(event_ref_from_selection)
    }

    fn focused_market(&self, config: &PredictionMarketTabConfig) -> Option<&PredictionMarket> {
        focused_market_of(self.event_detail.as_ref(), config)
    }

    fn focused_leg_ref(&self, config: &PredictionMarketTabConfig) -> Option<PredictionLegRef> {
        let mkt = self.focused_market(config)?;
        if let Some(lid) = config.focused_leg_id.as_deref()
            && let Some(l) = mkt.legs.iter().find(|l| l.leg.leg_id.as_str() == lid)
        {
            return Some(l.leg.clone());
        }
        primary_leg_of_market(mkt)
    }

    fn sync_streams_for_monitor(
        &mut self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        if tab.config.mode != WidgetMode::Monitor {
            self.service.stop_monitor_streams();
            return;
        }
        let Some(event) = Self::resolve_target_event(tab) else {
            self.service.stop_monitor_streams();
            return;
        };
        if !ctx.host.venue_states.is_loaded(event.route.venue) {
            self.service.stop_monitor_streams();
            return;
        }
        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            return;
        };

        let vis_legs: Vec<PredictionLegRef> = self.series.visible_legs().to_vec();
        if !vis_legs.is_empty() {
            self.service.sync_series_stream(
                Arc::clone(&source),
                event.clone(),
                vis_legs,
                tab.config.range,
            );
        }

        let all_legs: Vec<PredictionLegRef> = self
            .series
            .all_legs()
            .iter()
            .map(|l| l.leg.clone())
            .collect();
        if let Some(leg) = self.focused_leg_ref(&tab.config) {
            self.service.sync_book_subscription(
                Arc::clone(&source),
                event.clone(),
                all_legs.clone(),
                leg.clone(),
                tab.config.is_book_stream_active(),
            );
            self.service.sync_trades_subscription(
                source,
                event,
                all_legs,
                leg,
                tab.config.is_trades_stream_active(),
            );
        }
    }

    fn start_monitor_fetches(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
        force_refetch: bool,
    ) {
        let Some(event) = Self::resolve_target_event(tab) else {
            tab.status = WidgetStatusState::Ready;
            tab.has_content = true;
            return;
        };

        let venue = event.route.venue;
        if !ctx.host.venue_states.is_loaded(venue) {
            if self.event_detail.as_ref().is_none_or(|d| d.event != event) {
                let notice = venue_waiting_notice(
                    venue,
                    &ctx.host.venue_state(venue),
                    ctx.host.needs_credentials(venue),
                    &ctx.host.language,
                    None,
                );
                tab.status = WidgetStatusState::Waiting(notice);
                tab.has_content = false;
                return;
            }
        } else {
            tab.status = WidgetStatusState::Ready;
            tab.has_content = true;
        }

        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            return;
        };

        let has_detail = self.event_detail.as_ref().is_some_and(|d| d.event == event);
        if !has_detail || force_refetch {
            self.series_loading = true;
            self.series_error = None;
            self.service
                .fetch_event_detail(Arc::clone(&source), event.clone());
        } else {
            self.maybe_fetch_missing_series(&source, &event, &tab.config, force_refetch);
            self.sync_streams_for_monitor(tab, ctx);
        }
    }

    fn maybe_fetch_missing_series(
        &mut self,
        source: &Arc<dyn MarketDataSource>,
        event: &PredictionEventRef,
        config: &PredictionMarketTabConfig,
        force: bool,
    ) {
        let vis = self.series.visible_legs();
        if vis.is_empty() {
            return;
        }
        let all_cached = !force
            && vis
                .iter()
                .all(|leg| self.series.get(leg, config.range).is_some());
        if all_cached {
            self.series_loading = false;
            if let Some((lo, hi)) = self.series.visible_time_bounds(config.range) {
                self.viewport.set_data_bounds(lo, hi);
            }
            return;
        }
        self.series_loading = true;
        self.series_error = None;
        self.service.fetch_series(
            Arc::clone(source),
            event.clone(),
            vis.to_vec(),
            config.range,
        );
    }

    fn trigger_translation_if_enabled(
        &mut self,
        config: &PredictionMarketTabConfig,
        ctx: &WidgetContext<'_>,
    ) {
        let enabled = match config.mode {
            WidgetMode::Scanner => config.scanner.ai_translate_enabled,
            WidgetMode::Monitor => config.ai_translate_enabled,
        };
        if !enabled {
            self.translating = false;
            return;
        }
        let locale = ctx.host.language.current();
        if locale == Locale::En {
            self.translating = false;
            return;
        }
        let mut items: Vec<(SmolStr, String)> = Vec::new();
        match config.mode {
            WidgetMode::Scanner => {
                for entry in self.scanner.entries() {
                    let k = format_smolstr!("ev:{}", entry.card.event.event_id);
                    if self.translations.get(locale, k.as_str()).is_none() {
                        items.push((k, entry.card.title.to_string()));
                    }
                }
            }
            WidgetMode::Monitor => {
                if let Some(detail) = &self.event_detail {
                    let ev_k = format_smolstr!("ev:{}", detail.event.event_id);
                    if self.translations.get(locale, ev_k.as_str()).is_none() {
                        items.push((ev_k, detail.title.to_string()));
                    }
                    if let Some(desc) = detail.description.as_deref()
                        && !desc.trim().is_empty()
                    {
                        let dk = format_smolstr!("ev_desc:{}", detail.event.event_id);
                        if self.translations.get(locale, dk.as_str()).is_none() {
                            items.push((dk, desc.to_owned()));
                        }
                    }
                    for m in &detail.markets {
                        let mk = format_smolstr!("mkt:{}", m.market.market_id);
                        if self.translations.get(locale, mk.as_str()).is_none() {
                            items.push((mk, m.label.to_string()));
                        }
                        if let Some(md) = m.description.as_deref()
                            && !md.trim().is_empty()
                        {
                            let mdk = format_smolstr!("mkt_desc:{}", m.market.market_id);
                            if self.translations.get(locale, mdk.as_str()).is_none() {
                                items.push((mdk, md.to_owned()));
                            }
                        }
                    }
                }
            }
        }
        if items.is_empty() {
            self.translating = false;
            return;
        }
        let translator = ctx.host.service::<dyn LocalTranslationService>();
        match self.service.request_translation(translator, locale, items) {
            Some(failure) => {
                self.translating = false;
                push_translation_failure_toast(ctx, &failure);
            }
            None => {
                self.translating = true;
            }
        }
    }

    fn drain_service_events(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.service.drain_into(&mut self.events_scratch);
        if self.events_scratch.is_empty() {
            return;
        }
        let now_ms = self.clock.now_ms();
        let mut scanner_dirty = false;
        let active_event = Self::resolve_target_event(tab);
        let active_leg = self.focused_leg_ref(&tab.config);

        let mut events = std::mem::take(&mut self.events_scratch);
        for ev in events.drain(..) {
            match ev {
                PredictionServiceEvent::ScannerVenueLoaded { venue, page } => {
                    self.scanner.replace_venue_page(venue, page, now_ms);
                    scanner_dirty = true;
                }
                PredictionServiceEvent::ScannerVenueFailed { venue, error } => {
                    self.scanner.set_venue_status(
                        venue,
                        VenueScannerStatus::Error(SmolStr::new(error.to_string())),
                    );
                    self.dirty.insert(DirtyFlags::SCANNER);
                }
                PredictionServiceEvent::EventDetailLoaded { event, detail } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    let _ = self.series.sync_event_detail(
                        &detail,
                        &tab.config.pinned_market_ids,
                        tab.config.drilldown_market_id.as_deref(),
                    );
                    if tab.config.focused_market_id.is_none()
                        && let Some(first) = detail.markets.first()
                    {
                        tab.config.focused_market_id = Some(first.market.market_id.clone());
                    }
                    self.cached_dist =
                        detect_implied_distribution(&detail.markets, tab.config.vig_normalized);
                    if self.cached_dist.is_none()
                        && tab.config.chart_mode == ChartMode::Distribution
                    {
                        tab.config.chart_mode = ChartMode::Trend;
                    }
                    self.event_detail = Some(detail);
                    tab.status = WidgetStatusState::Ready;
                    tab.has_content = true;
                    self.tabs_dirty = true;
                    if let Some(source) = ctx.host.service::<dyn MarketDataSource>() {
                        self.maybe_fetch_missing_series(&source, &event, &tab.config, false);
                    }
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::BASE_CHART
                            | DirtyFlags::LEGEND
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::RULES
                            | DirtyFlags::STREAMS,
                    );
                    self.trigger_translation_if_enabled(&tab.config, ctx);
                }
                PredictionServiceEvent::EventDetailFailed { event, error } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    self.series_loading = false;
                    if self.event_detail.is_none() {
                        tab.status = WidgetStatusState::Failed(FailureSpec::new(
                            "prediction_detail",
                            LocalizedText::literal(error.to_string()),
                        ));
                        tab.has_content = false;
                    }
                }
                PredictionServiceEvent::SeriesLoaded {
                    event,
                    range,
                    series,
                } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    self.series_loading = false;
                    self.series_error = None;
                    self.series.ingest_snapshot(range, &series);
                    if range == tab.config.range {
                        if let Some((lo, hi)) = self.series.visible_time_bounds(range) {
                            self.viewport.set_data_bounds(lo, hi);
                        }
                        self.dirty.insert(
                            DirtyFlags::BASE_CHART | DirtyFlags::LEGEND | DirtyFlags::SUMMARY,
                        );
                    }
                }
                PredictionServiceEvent::SeriesFailed {
                    event,
                    range,
                    error,
                } => {
                    if active_event.as_ref() != Some(&event) || range != tab.config.range {
                        continue;
                    }
                    self.series_loading = false;
                    self.series_error = Some(SmolStr::new(error.to_string()));
                    self.dirty.insert(DirtyFlags::BASE_CHART);
                }
                PredictionServiceEvent::SeriesLive { event, series } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    let focus_leg = self.focused_leg_ref(&tab.config);
                    let prev_focus_p = focus_leg
                        .as_ref()
                        .and_then(|l| self.series.get(l, tab.config.range))
                        .and_then(|b| b.latest_prob());
                    let prev_vis: Vec<Option<f32>> = self
                        .series
                        .visible_legs()
                        .iter()
                        .map(|l| {
                            self.series
                                .get(l, tab.config.range)
                                .and_then(|b| b.latest_prob())
                        })
                        .collect();
                    if self.series.ingest_live(tab.config.range, &series) {
                        if let Some((lo, hi)) = self.series.visible_time_bounds(tab.config.range) {
                            self.viewport.set_data_bounds(lo, hi);
                        }
                        self.dirty.insert(DirtyFlags::BASE_CHART);
                        let legend_changed =
                            self.series.visible_legs().iter().zip(prev_vis.iter()).any(
                                |(l, &prev)| {
                                    self.series
                                        .get(l, tab.config.range)
                                        .and_then(|b| b.latest_prob())
                                        != prev
                                },
                            );
                        if legend_changed {
                            self.dirty.insert(DirtyFlags::LEGEND);
                        }
                        let next_focus_p = focus_leg
                            .as_ref()
                            .and_then(|l| self.series.get(l, tab.config.range))
                            .and_then(|b| b.latest_prob());
                        if prev_focus_p != next_focus_p {
                            self.dirty.insert(DirtyFlags::SUMMARY);
                        }
                    }
                }
                PredictionServiceEvent::BookLoaded { leg, book } => {
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.book_overlay = BookOverlayState::Ready;
                    if self.book.apply_snapshot(&book) {
                        let fallback = self.focused_market_fallback_prob(&tab.config);
                        self.book.group_into(
                            tab.config.book_grouping_mult,
                            DEFAULT_BOOK_WINDOW_ROWS,
                            fallback,
                            &mut self.book_snapshot,
                        );
                        self.dirty
                            .insert(DirtyFlags::BOOK | DirtyFlags::DEPTH | DirtyFlags::SUMMARY);
                        if tab.config.show_bid_ask_guides {
                            self.dirty.insert(DirtyFlags::BASE_CHART);
                        }
                    }
                }
                PredictionServiceEvent::BookFailed { leg, error } => {
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.book_overlay = match error {
                        MarketError::NoOrderBook => BookOverlayState::NoOrderBook,
                        other => BookOverlayState::Error(SmolStr::new(other.to_string())),
                    };
                    self.dirty.insert(DirtyFlags::BOOK);
                }
                PredictionServiceEvent::BookLive { leg, updates } => {
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    let prev_bbo = (
                        self.book.best_bid(),
                        self.book.best_ask(),
                        self.book.last_trade_price(),
                    );
                    let (ask_cut, bid_cut) =
                        self.book_snapshot.window_cutoffs(DEFAULT_BOOK_WINDOW_ROWS);
                    let mut affects_window = false;
                    let mut any_applied = false;
                    for upd in &updates {
                        affects_window |= self.book.update_affects_window(upd, ask_cut, bid_cut);
                        any_applied |= self.book.apply_update(upd);
                    }
                    if any_applied && affects_window {
                        let fallback = self.focused_market_fallback_prob(&tab.config);
                        self.book.group_into(
                            tab.config.book_grouping_mult,
                            DEFAULT_BOOK_WINDOW_ROWS,
                            fallback,
                            &mut self.book_snapshot,
                        );
                        let next_bbo = (
                            self.book.best_bid(),
                            self.book.best_ask(),
                            self.book.last_trade_price(),
                        );
                        self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                        if next_bbo != prev_bbo {
                            self.dirty.insert(DirtyFlags::SUMMARY);
                            if tab.config.show_bid_ask_guides {
                                self.dirty.insert(DirtyFlags::BASE_CHART);
                            }
                        }
                    }
                }
                PredictionServiceEvent::TradesLoaded { leg, trades } => {
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.trades
                        .ingest_batch(&trades, tab.config.whale_threshold, false);
                    self.dirty.insert(DirtyFlags::TRADES);
                }
                PredictionServiceEvent::TradesLive { leg, trades } => {
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    let outcome =
                        self.trades
                            .ingest_batch(&trades, tab.config.whale_threshold, true);
                    if outcome.added_count > 0 {
                        self.dirty.insert(DirtyFlags::TRADES);
                    }
                    if outcome.whale_triggered
                        && tab.config.whale_sound_enabled
                        && self
                            .last_whale_cue_ms
                            .is_none_or(|prev| now_ms.saturating_sub(prev) >= WHALE_CUE_COOLDOWN_MS)
                        && let Some(audio) = ctx.host.audio()
                    {
                        self.last_whale_cue_ms = Some(now_ms);
                        let _ = audio.play_cue(CUE_WHALE_TRADE.as_str());
                    }
                }
                PredictionServiceEvent::TranslationChunk { locale, items, .. } => {
                    self.translations.insert_batch(locale, items);
                    self.tabs_dirty = true;
                    self.dirty.insert(
                        DirtyFlags::SCANNER
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::BASE_CHART
                            | DirtyFlags::LEGEND
                            | DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::RULES,
                    );
                }
                PredictionServiceEvent::TranslationCompleted { .. } => {
                    self.translating = false;
                    self.dirty.insert(DirtyFlags::TOOLBAR);
                }
                PredictionServiceEvent::TranslationStatus { failure, .. } => {
                    self.translating = false;
                    self.dirty.insert(DirtyFlags::TOOLBAR);
                    push_translation_failure_toast(ctx, &failure);
                }
                PredictionServiceEvent::SeriesGapDetected { .. }
                | PredictionServiceEvent::SeriesStreamStatus { .. }
                | PredictionServiceEvent::BookGapDetected { .. }
                | PredictionServiceEvent::BookStreamStatus { .. }
                | PredictionServiceEvent::TradesFailed { .. }
                | PredictionServiceEvent::TradesGapDetected { .. }
                | PredictionServiceEvent::TradesStreamStatus { .. } => {}
            }
        }
        self.events_scratch = events;

        if scanner_dirty {
            self.scanner
                .apply_filter_and_sort(&tab.config.scanner, now_ms);
            self.dirty.insert(DirtyFlags::SCANNER | DirtyFlags::TOOLBAR);
            self.trigger_translation_if_enabled(&tab.config, ctx);
        }
    }

    fn drain_view_actions(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.actions_scratch.clear();
        self.actions_scratch
            .extend(self.actions.borrow_mut().drain(..));
        if self.actions_scratch.is_empty() {
            return;
        }
        let now_ms = self.clock.now_ms();
        let actions = std::mem::take(&mut self.actions_scratch);
        for action in actions {
            match action {
                ViewAction::BodyResized(w, h) => {
                    if w.is_finite() && w > 0.0 && (w - self.body_width).abs() > 0.5
                        || h.is_finite() && h > 0.0 && (h - self.body_height).abs() > 0.5
                    {
                        self.body_width = w.max(1.0);
                        self.body_height = h.max(1.0);
                        self.dirty.insert(
                            DirtyFlags::TOOLBAR
                                | DirtyFlags::SUMMARY
                                | DirtyFlags::SCANNER
                                | DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::OUTCOMES
                                | DirtyFlags::BOOK
                                | DirtyFlags::TRADES,
                        );
                    }
                }
                ViewAction::PlotResized => {
                    self.dirty
                        .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                }
                ViewAction::DepthPlotResized => {
                    self.dirty.insert(DirtyFlags::DEPTH);
                }
                ViewAction::SwitchToScanner => {
                    if tab.config.mode != WidgetMode::Scanner {
                        tab.config.mode = WidgetMode::Scanner;
                        self.chrome.close_popovers(ctx.ui.window);
                        self.service.stop_monitor_streams();
                        self.clear_hover_state(ctx);
                        self.ensure_mode_views(WidgetMode::Scanner, &tab.config, ctx);
                        if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                            let _ = self.service.fetch_scanner_venues(
                                &src,
                                &ctx.host.venue_states,
                                &tab.config.scanner,
                            );
                        }
                        self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
                        self.tabs_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ReturnToMonitor => {
                    if Self::resolve_target_event(tab).is_some()
                        && tab.config.mode != WidgetMode::Monitor
                    {
                        tab.config.mode = WidgetMode::Monitor;
                        self.chrome.close_popovers(ctx.ui.window);
                        self.ensure_mode_views(WidgetMode::Monitor, &tab.config, ctx);
                        self.start_monitor_fetches(tab, ctx, false);
                        self.dirty.insert(DirtyFlags::ALL);
                        self.tabs_dirty = true;
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ExitDrilldown => {
                    if tab.config.drilldown_market_id.take().is_some() {
                        self.resync_series_legs(tab, ctx);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::OpenRulesTab => {
                    tab.config.subpanel_tab = SubPanelTab::Rules;
                    tab.config.subpanel_open = true;
                    if BreakpointTier::from_width(self.body_width) == BreakpointTier::Narrow {
                        self.narrow_tab = NarrowViewTab::Rules;
                    }
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR
                            | DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::RULES
                            | DirtyFlags::STREAMS,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::OpenExternalUrl => {
                    if let Some(url) = self.resolve_external_url(tab) {
                        ctx.host.open_url(&url);
                    }
                }
                ViewAction::ScannerSelectVenue(v) => {
                    if tab.config.scanner.venue_filter != v {
                        tab.config.scanner.venue_filter = v;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerSelectCategory(cat) => {
                    if tab.config.scanner.category != cat {
                        tab.config.scanner.category = cat;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerSearchChanged(q) => {
                    if tab.config.scanner.search != q {
                        tab.config.scanner.search = q;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::SCANNER);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerSelectSort(sort) => {
                    if tab.config.scanner.sort != sort {
                        tab.config.scanner.sort = sort;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerRefresh => {
                    if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                        let _ = self.service.fetch_scanner_venues(
                            &src,
                            &ctx.host.venue_states,
                            &tab.config.scanner,
                        );
                    }
                    self.dirty.insert(DirtyFlags::SCANNER);
                }
                ViewAction::ScannerToggleOverflow => {
                    self.chrome.toggle_scanner_overflow_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &tab.config,
                        self.scanner.categories(),
                    );
                }
                ViewAction::ScannerScrollBy(dy) => {
                    if let Some(sv) = &mut self.scanner_view {
                        sv.scroll_by(dy, self.scanner.visible_len(), ctx.ui.window);
                        self.dirty.insert(DirtyFlags::SCANNER);
                    }
                }
                ViewAction::ScannerSetScroll(off) => {
                    if let Some(sv) = &mut self.scanner_view {
                        sv.set_scroll_y(off, self.scanner.visible_len(), ctx.ui.window);
                        self.dirty.insert(DirtyFlags::SCANNER);
                    }
                }
                ViewAction::ScannerOpenEvent {
                    event,
                    new_tab,
                    force_local,
                } => {
                    let sel = selection_from_event_ref(&event);
                    if new_tab {
                        self.pending_tab_op = Some(PendingTabOp::OpenInNewTab(sel));
                    } else if force_local {
                        if tab.selection.as_ref() == Some(&sel) {
                            tab.config.mode = WidgetMode::Monitor;
                            self.ensure_mode_views(WidgetMode::Monitor, &tab.config, ctx);
                            self.start_monitor_fetches(tab, ctx, false);
                            self.dirty = DirtyFlags::ALL;
                            self.tabs_dirty = true;
                            ctx.mark_config_dirty();
                        } else {
                            self.pending_tab_op = Some(PendingTabOp::OpenInCurrentTab(sel));
                        }
                    } else {
                        self.pending_tab_op = Some(PendingTabOp::PublishFollowOnly(sel));
                    }
                }
                ViewAction::ScannerConnectVenue(venue) => {
                    ctx.request_venue_action(VenueHostRequest::Connect(venue));
                }
                ViewAction::ScannerConfigureCredentials(venue) => {
                    ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(venue));
                }
                ViewAction::SelectGroup(grp) => {
                    if tab.config.active_group != grp {
                        tab.config.active_group = grp;
                        self.dirty
                            .insert(DirtyFlags::TOOLBAR | DirtyFlags::OUTCOMES);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SelectRange(range) => {
                    if tab.config.range != range {
                        tab.config.range = range;
                        self.viewport.clear();
                        self.clear_hover_state(ctx);
                        if let Some(event) = Self::resolve_target_event(tab)
                            && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
                        {
                            self.maybe_fetch_missing_series(&src, &event, &tab.config, false);
                        }
                        self.dirty.insert(
                            DirtyFlags::TOOLBAR
                                | DirtyFlags::BASE_CHART
                                | DirtyFlags::LEGEND
                                | DirtyFlags::STREAMS,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SelectChartMode(mode) => {
                    if tab.config.chart_mode != mode {
                        tab.config.chart_mode = mode;
                        self.clear_hover_state(ctx);
                        self.dirty
                            .insert(DirtyFlags::TOOLBAR | DirtyFlags::BASE_CHART);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ToggleChartOptionsPopover => {
                    let supports_candles = self.supports_candles(&tab.config);
                    let supports_vig = self.supports_vig();
                    let has_dist = self.cached_dist.is_some();
                    self.chrome.toggle_chart_options_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &tab.config,
                        supports_candles,
                        supports_vig,
                        has_dist,
                    );
                }
                ViewAction::SelectChartScale(scale) => {
                    tab.config.chart_scale = scale;
                    self.dirty
                        .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::SelectOddsUnit(unit) => {
                    tab.config.odds_unit = unit;
                    self.dirty.insert(
                        DirtyFlags::SUMMARY
                            | DirtyFlags::BASE_CHART
                            | DirtyFlags::LEGEND
                            | DirtyFlags::HOVER_CHART
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::BOOK
                            | DirtyFlags::DEPTH
                            | DirtyFlags::TRADES,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::SelectCurveStyle(style) => {
                    tab.config.curve_style = style;
                    self.dirty.insert(DirtyFlags::BASE_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleCandles(v) => {
                    tab.config.show_candles = v;
                    self.dirty.insert(DirtyFlags::BASE_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleVolume(v) => {
                    tab.config.show_volume = v;
                    self.dirty.insert(DirtyFlags::BASE_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleArea(v) => {
                    tab.config.show_area = v;
                    self.dirty.insert(DirtyFlags::BASE_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleMidline50(v) => {
                    tab.config.show_midline_50 = v;
                    self.dirty.insert(DirtyFlags::BASE_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleBidAskGuides(v) => {
                    tab.config.show_bid_ask_guides = v;
                    self.dirty
                        .insert(DirtyFlags::BASE_CHART | DirtyFlags::STREAMS);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleFutureDimming(v) => {
                    tab.config.show_future_dimming = v;
                    self.dirty.insert(DirtyFlags::HOVER_CHART);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleVigNormalize(v) => {
                    tab.config.vig_normalized = v;
                    if let Some(detail) = &self.event_detail {
                        self.cached_dist = detect_implied_distribution(&detail.markets, v);
                    }
                    self.dirty.insert(
                        DirtyFlags::BASE_CHART
                            | DirtyFlags::LEGEND
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::SUMMARY,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleRuler(v) => {
                    tab.config.ruler_active = v;
                    if let Some(ch) = &self.chart {
                        ch.set_ruler_mode_flag(v);
                    }
                    if !v {
                        self.ruler_anchor = None;
                        self.ruler_eval = None;
                        if let Some(ch) = &mut self.chart {
                            ch.clear_ruler(ctx.ui.window);
                        }
                    }
                    ctx.mark_config_dirty();
                }
                ViewAction::ResetZoom => {
                    self.viewport.reset();
                    self.dirty
                        .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                }
                ViewAction::ToggleAiTranslate => {
                    match tab.config.mode {
                        WidgetMode::Scanner => {
                            tab.config.scanner.ai_translate_enabled =
                                !tab.config.scanner.ai_translate_enabled;
                        }
                        WidgetMode::Monitor => {
                            tab.config.ai_translate_enabled = !tab.config.ai_translate_enabled;
                        }
                    }
                    self.trigger_translation_if_enabled(&tab.config, ctx);
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR
                            | DirtyFlags::SCANNER
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::BASE_CHART
                            | DirtyFlags::LEGEND
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::RULES,
                    );
                    self.tabs_dirty = true;
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleSubPanelDock => {
                    tab.config.subpanel_dock = match tab.config.subpanel_dock {
                        SubPanelDock::Right => SubPanelDock::Bottom,
                        SubPanelDock::Bottom => SubPanelDock::Right,
                    };
                    self.dirty
                        .insert(DirtyFlags::TOOLBAR | DirtyFlags::SUBPANEL_LAYOUT);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleSubPanelOpen => {
                    tab.config.subpanel_open = !tab.config.subpanel_open;
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR | DirtyFlags::SUBPANEL_LAYOUT | DirtyFlags::STREAMS,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ChartHoverMove { x, y } => {
                    self.hover_local = Some((x, y));
                    let next_ts = self.peek_snapped_ts(x, tab.config.range);
                    if self.hover_active
                        && next_ts.is_some()
                        && next_ts == self.last_hover_snapped_ts
                        && self.ruler_anchor.is_none()
                    {
                        self.dirty.insert(DirtyFlags::HOVER_CURSOR_Y);
                    } else {
                        self.dirty.insert(DirtyFlags::HOVER_CHART);
                    }
                }
                ViewAction::ChartHoverLeave => {
                    self.clear_hover_state(ctx);
                }
                ViewAction::ChartWheelZoom { norm_x, delta_y } => {
                    if self.viewport.zoom_wheel(norm_x, delta_y) {
                        self.dirty
                            .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                    }
                }
                ViewAction::ChartDragPan { dx_px } => {
                    let plot_w = self
                        .cached_base_scene
                        .as_ref()
                        .map_or(self.body_width, |s| s.plot.width);
                    if self.viewport.drag_pan(dx_px, plot_w) {
                        self.dirty
                            .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                    }
                }
                ViewAction::ChartXAxisStretchStart => {
                    self.xaxis_stretch_bounds =
                        Some((self.viewport.x_min_ms, self.viewport.x_max_ms));
                }
                ViewAction::ChartXAxisStretchMove {
                    total_dx_px,
                    norm_x,
                } => {
                    if let Some((init_min, init_max)) = self.xaxis_stretch_bounds
                        && self
                            .viewport
                            .stretch_x_axis(init_min, init_max, total_dx_px, norm_x)
                    {
                        self.dirty
                            .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                    }
                }
                ViewAction::ChartXAxisStretchEnd => {
                    self.xaxis_stretch_bounds = None;
                }
                ViewAction::ChartRulerStart { x, y } => {
                    if let Some(anchor) = self.compute_ruler_anchor(x, y, tab.config.range) {
                        self.ruler_anchor = Some(anchor);
                        self.ruler_eval = self.compute_ruler_eval(anchor, x, y, tab.config.range);
                        self.dirty.insert(DirtyFlags::RULER_ONLY);
                    }
                }
                ViewAction::ChartRulerUpdate { x, y } => {
                    if let Some(anchor) = self.ruler_anchor {
                        self.ruler_eval = self.compute_ruler_eval(anchor, x, y, tab.config.range);
                        self.dirty.insert(DirtyFlags::RULER_ONLY);
                    }
                }
                ViewAction::ChartRulerFinish => {
                    if self.ruler_eval.is_some() {
                        self.dirty.insert(DirtyFlags::RULER_ONLY);
                    }
                }
                ViewAction::ChartEscape => {
                    tab.config.ruler_active = false;
                    self.ruler_anchor = None;
                    self.ruler_eval = None;
                    if let Some(ch) = &mut self.chart {
                        ch.set_ruler_mode_flag(false);
                        ch.clear_ruler(ctx.ui.window);
                    }
                    ctx.mark_config_dirty();
                }
                ViewAction::ChartBackToLatest => {
                    if self.viewport.back_to_latest() {
                        self.dirty
                            .insert(DirtyFlags::BASE_CHART | DirtyFlags::HOVER_CHART);
                    }
                }
                ViewAction::LegendHover(leg) => {
                    if self.hovered_legend_leg != leg {
                        self.hovered_legend_leg = leg;
                        self.dirty
                            .insert(DirtyFlags::BASE_CHART | DirtyFlags::LEGEND);
                    }
                }
                ViewAction::LegendToggle(leg) => {
                    let visible_count = self
                        .series
                        .visible_legs()
                        .iter()
                        .filter(|l| !self.hidden_legs.contains(*l))
                        .count();
                    if self.hidden_legs.contains(&leg) {
                        self.hidden_legs.remove(&leg);
                    } else if visible_count > 1 {
                        self.hidden_legs.insert(leg.clone());
                    }
                    tab.config.focused_market_id = Some(leg.market.market_id.clone());
                    tab.config.focused_leg_id = Some(leg.leg_id);
                    self.reset_focused_book_trades();
                    self.dirty.insert(
                        DirtyFlags::BASE_CHART
                            | DirtyFlags::LEGEND
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::STREAMS
                            | DirtyFlags::RULES,
                    );
                }
                ViewAction::LegendSolo(leg) => {
                    let vis: Vec<PredictionLegRef> = self.series.visible_legs().to_vec();
                    let already_solo = vis
                        .iter()
                        .all(|l| (l == &leg) != self.hidden_legs.contains(l));
                    self.hidden_legs.clear();
                    if !already_solo {
                        for other in vis {
                            if other != leg {
                                self.hidden_legs.insert(other);
                            }
                        }
                    }
                    self.dirty
                        .insert(DirtyFlags::BASE_CHART | DirtyFlags::LEGEND);
                }
                ViewAction::ChartRetry => {
                    self.start_monitor_fetches(tab, ctx, true);
                }
                ViewAction::SelectNarrowTab(nt) => {
                    self.narrow_tab = nt;
                    if let Some(sub) = nt.to_subpanel() {
                        tab.config.subpanel_tab = sub;
                    }
                    self.dirty.insert(
                        DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::BASE_CHART
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::BOOK
                            | DirtyFlags::DEPTH
                            | DirtyFlags::TRADES
                            | DirtyFlags::RULES
                            | DirtyFlags::STREAMS,
                    );
                }
                ViewAction::SelectSubPanelTab(sub_tab) => {
                    if tab.config.subpanel_tab != sub_tab {
                        tab.config.subpanel_tab = sub_tab;
                        self.dirty.insert(
                            DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::OUTCOMES
                                | DirtyFlags::BOOK
                                | DirtyFlags::DEPTH
                                | DirtyFlags::TRADES
                                | DirtyFlags::RULES
                                | DirtyFlags::STREAMS,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SelectFocusedLeg(leg_id) => {
                    if tab.config.focused_leg_id.as_deref() != Some(leg_id.as_str()) {
                        tab.config.focused_leg_id = Some(leg_id);
                        self.reset_focused_book_trades();
                        self.dirty.insert(
                            DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::BOOK
                                | DirtyFlags::DEPTH
                                | DirtyFlags::TRADES
                                | DirtyFlags::STREAMS,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SplitterDragRatio(ratio) => {
                    let clamped = PredictionMarketTabConfig::clamp_split_ratio(ratio);
                    if (tab.config.split_ratio - clamped).abs() > 0.002 {
                        tab.config.split_ratio = clamped;
                        self.dirty
                            .insert(DirtyFlags::SUBPANEL_LAYOUT | DirtyFlags::BASE_CHART);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::OutcomesSortBy(field) => {
                    if tab.config.outcomes_sort == field {
                        tab.config.outcomes_sort_asc = !tab.config.outcomes_sort_asc;
                    } else {
                        tab.config.outcomes_sort = field;
                        tab.config.outcomes_sort_asc = false;
                    }
                    self.dirty.insert(DirtyFlags::OUTCOMES);
                    ctx.mark_config_dirty();
                }
                ViewAction::OutcomesTogglePin(market_id) => {
                    if tab.config.pinned_market_ids.is_empty() {
                        for leg in self.series.visible_legs() {
                            let _ = tab.config.pin_market(leg.market.market_id.clone());
                        }
                    }
                    match tab.config.toggle_pin_market(market_id) {
                        PinToggleResult::Pinned | PinToggleResult::Unpinned => {
                            self.resync_series_legs(tab, ctx);
                            ctx.mark_config_dirty();
                        }
                        PinToggleResult::CapReached => {
                            ctx.push_toast(ToastItem::new(
                                ToastTone::Warning,
                                ctx.text("widget.prediction_market.outcomes_max_curves_notice"),
                            ));
                        }
                    }
                }
                ViewAction::OutcomesFocusMarket(market_id) => {
                    if tab.config.focused_market_id.as_deref() != Some(market_id.as_str()) {
                        tab.config.focused_market_id = Some(market_id);
                        tab.config.focused_leg_id = None;
                        self.reset_focused_book_trades();
                        self.dirty.insert(
                            DirtyFlags::OUTCOMES
                                | DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::SUMMARY
                                | DirtyFlags::RULES
                                | DirtyFlags::STREAMS,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::OutcomesDrilldownMarket(market_id) => {
                    tab.config.drilldown_market_id = Some(market_id.clone());
                    tab.config.focused_market_id = Some(market_id);
                    tab.config.focused_leg_id = None;
                    self.reset_focused_book_trades();
                    self.resync_series_legs(tab, ctx);
                    ctx.mark_config_dirty();
                }
                ViewAction::OutcomesScrollBy(dy) => {
                    let count = self.event_detail.as_ref().map_or(0, |d| d.markets.len());
                    if let Some(sub) = &mut self.subpanel
                        && let Some(ov) = sub.outcomes_mut()
                    {
                        ov.scroll_by(dy, count, ctx.ui.window);
                        self.dirty.insert(DirtyFlags::OUTCOMES);
                    }
                }
                ViewAction::OutcomesSetScroll(off) => {
                    let count = self.event_detail.as_ref().map_or(0, |d| d.markets.len());
                    if let Some(sub) = &mut self.subpanel
                        && let Some(ov) = sub.outcomes_mut()
                    {
                        ov.set_scroll_y(off, count, ctx.ui.window);
                        self.dirty.insert(DirtyFlags::OUTCOMES);
                    }
                }
                ViewAction::SelectBookMode(mode) => {
                    tab.config.book_mode = mode;
                    self.dirty.insert(DirtyFlags::BOOK);
                    ctx.mark_config_dirty();
                }
                ViewAction::SelectBookGrouping(mult) => {
                    let norm = PredictionMarketTabConfig::normalize_grouping_mult(mult);
                    if tab.config.book_grouping_mult != norm {
                        tab.config.book_grouping_mult = norm;
                        let fallback = self.focused_market_fallback_prob(&tab.config);
                        self.book.group_into(
                            norm,
                            DEFAULT_BOOK_WINDOW_ROWS,
                            fallback,
                            &mut self.book_snapshot,
                        );
                        self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::BookScrollBy { is_ask, delta_y } => {
                    let total = if is_ask {
                        self.book_snapshot.asks.len()
                    } else {
                        self.book_snapshot.bids.len()
                    };
                    if let Some(sub) = &mut self.subpanel
                        && let Some(bv) = sub.book_mut()
                    {
                        bv.scroll_side_by(is_ask, delta_y, total, ctx.ui.window);
                        self.dirty.insert(DirtyFlags::BOOK);
                    }
                }
                ViewAction::BookSetScroll { is_ask, row } => {
                    let total = if is_ask {
                        self.book_snapshot.asks.len()
                    } else {
                        self.book_snapshot.bids.len()
                    };
                    if let Some(sub) = &mut self.subpanel
                        && let Some(bv) = sub.book_mut()
                    {
                        bv.set_side_scroll(is_ask, row, total, ctx.ui.window);
                        self.dirty.insert(DirtyFlags::BOOK);
                    }
                }
                ViewAction::BookHover { is_ask, position } => {
                    let proj = if let Some(sub) = &mut self.subpanel
                        && let Some(bv) = sub.book_mut()
                    {
                        bv.handle_hover(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            &self.book_snapshot,
                            tab.config.odds_unit,
                            is_ask,
                            position,
                        )
                    } else {
                        None
                    };
                    self.projected_book_price = proj;
                    self.sync_book_projection_line(ctx);
                }
                ViewAction::BookHoverLeave => {
                    if let Some(sub) = &mut self.subpanel
                        && let Some(bv) = sub.book_mut()
                    {
                        bv.hide_hover(ctx.ui.window, &ctx.ui.theme);
                    }
                    self.projected_book_price = None;
                    self.sync_book_projection_line(ctx);
                }
                ViewAction::BookRetry => {
                    self.book_overlay = BookOverlayState::Ready;
                    self.service.stop_monitor_streams();
                    self.dirty.insert(DirtyFlags::STREAMS | DirtyFlags::BOOK);
                }
                ViewAction::DepthHoverMove { x, y } => {
                    if let Some(sub) = &mut self.subpanel
                        && let Some(dv) = sub.depth_mut()
                    {
                        dv.sync_hover(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            &self.book_snapshot,
                            tab.config.odds_unit,
                            x,
                            y,
                        );
                    }
                }
                ViewAction::DepthHoverLeave => {
                    if let Some(sub) = &mut self.subpanel
                        && let Some(dv) = sub.depth_mut()
                    {
                        dv.clear_hover(ctx.ui.window);
                    }
                }
                ViewAction::SelectTradeMinNotional(val) => {
                    tab.config.trade_min_notional = val;
                    self.trades.set_min_notional(val);
                    self.dirty.insert(DirtyFlags::TRADES);
                    ctx.mark_config_dirty();
                }
                ViewAction::SelectWhaleThreshold(val) => {
                    tab.config.whale_threshold = val;
                    self.dirty.insert(DirtyFlags::TRADES);
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleWhaleSound => {
                    tab.config.whale_sound_enabled = !tab.config.whale_sound_enabled;
                    self.dirty.insert(DirtyFlags::TRADES | DirtyFlags::STREAMS);
                    ctx.mark_config_dirty();
                }
                ViewAction::TradesScrollBy(dy) => {
                    if let Some(sub) = &mut self.subpanel
                        && let Some(tv) = sub.trades_mut()
                    {
                        tv.scroll_by(dy, self.trades.filtered_indices().len(), ctx.ui.window);
                        self.dirty.insert(DirtyFlags::TRADES);
                    }
                }
                ViewAction::TradesSetScroll(off) => {
                    if let Some(sub) = &mut self.subpanel
                        && let Some(tv) = sub.trades_mut()
                    {
                        tv.set_scroll_y(off, self.trades.filtered_indices().len(), ctx.ui.window);
                        self.dirty.insert(DirtyFlags::TRADES);
                    }
                }
                ViewAction::CopyText(text) => {
                    ctx.host.set_clipboard(text.as_str());
                    ctx.push_toast(ToastItem::new(
                        ToastTone::Success,
                        ctx.text("widget.prediction_market.rules.copied"),
                    ));
                }
            }
        }
    }

    fn check_layout_rects(
        &mut self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        window: &ui::app::Window,
    ) {
        if tab.config.mode == WidgetMode::Scanner {
            if let Some(sv) = &self.scanner_view
                && sv.rect_changed(window)
            {
                self.dirty.insert(DirtyFlags::SCANNER);
            }
            return;
        }
        if let Some(ch) = &self.chart
            && ch.rect_changed(window)
        {
            self.dirty.insert(DirtyFlags::BASE_CHART);
        }
        let tier = BreakpointTier::from_width(self.body_width);
        let inspector_visible = match tier {
            BreakpointTier::Narrow => self.narrow_tab != NarrowViewTab::Chart,
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_open,
        };
        if !inspector_visible {
            return;
        }
        let active_sub = match tier {
            BreakpointTier::Narrow => self
                .narrow_tab
                .to_subpanel()
                .unwrap_or(tab.config.subpanel_tab),
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_tab,
        };
        if let Some(sub) = &self.subpanel {
            match active_sub {
                SubPanelTab::Outcomes => {
                    if sub.outcomes().is_some_and(|v| v.rect_changed(window)) {
                        self.dirty.insert(DirtyFlags::OUTCOMES);
                    }
                }
                SubPanelTab::Book => {
                    if sub.book().is_some_and(|v| v.rect_changed(window)) {
                        self.dirty.insert(DirtyFlags::BOOK);
                    }
                }
                SubPanelTab::Depth => {
                    if sub.depth().is_some_and(|v| v.rect_changed(window)) {
                        self.dirty.insert(DirtyFlags::DEPTH);
                    }
                }
                SubPanelTab::Trades => {
                    if sub.trades().is_some_and(|v| v.rect_changed(window)) {
                        self.dirty.insert(DirtyFlags::TRADES);
                    }
                }
                SubPanelTab::Rules => {}
            }
        }
    }

    fn flush_dirty(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if self.dirty.is_empty() {
            return;
        }
        let now_ms = self.clock.now_ms();
        let utc_offset = ctx.host.current_time_zone(ctx.reactive);
        let tier = BreakpointTier::from_width(self.body_width);
        self.ensure_mode_views(tab.config.mode, &tab.config, ctx);

        if self.dirty.contains(DirtyFlags::STREAMS) {
            self.dirty.remove(DirtyFlags::STREAMS);
            self.sync_streams_for_monitor(tab, ctx);
        }

        if self.dirty.contains(DirtyFlags::TOOLBAR) {
            self.dirty.remove(DirtyFlags::TOOLBAR);
            let has_selection = Self::resolve_target_event(tab).is_some();
            self.chrome.sync_toolbar(
                &mut ctx.ui,
                &ctx.host.language,
                &tab.config,
                self.body_width,
                has_selection,
                self.scanner.categories(),
                self.event_detail.as_ref(),
                self.cached_dist.is_some(),
                self.translating,
            );
        }

        if tab.config.mode == WidgetMode::Scanner {
            if self.dirty.contains(DirtyFlags::SCANNER) {
                self.dirty.remove(DirtyFlags::SCANNER);
                if let Some(sv) = &mut self.scanner_view {
                    sv.set_linked_follow(ctx.follow_group().is_some());
                    sv.sync(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &self.scanner,
                        &tab.config.scanner,
                        &ctx.host.venue_states,
                        &self.translations,
                        now_ms,
                    );
                }
            }
            self.dirty = DirtyFlags::NONE;
            return;
        }

        if self.dirty.contains(DirtyFlags::SUMMARY) {
            self.dirty.remove(DirtyFlags::SUMMARY);
            let summary = self.build_summary_data(&tab.config, &ctx.host.language, now_ms);
            self.chrome.sync_summary_and_banner(
                &mut ctx.ui,
                &ctx.host.language,
                &summary,
                tab.config.odds_unit,
                now_ms,
                self.body_height,
            );
        }

        if self.dirty.contains(DirtyFlags::SUBPANEL_LAYOUT) {
            self.dirty.remove(DirtyFlags::SUBPANEL_LAYOUT);
            let focused_mkt = self.focused_market(&tab.config).cloned();
            let translated_mkt = focused_mkt.as_ref().and_then(|m| {
                if tab.config.ai_translate_enabled {
                    let key = format_smolstr!("mkt:{}", m.market.market_id);
                    self.translations
                        .get(ctx.host.language.current(), key.as_str())
                        .map(str::to_owned)
                } else {
                    None
                }
            });
            if let Some(sub) = &mut self.subpanel {
                sub.sync_layout(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    tier,
                    &tab.config,
                    self.narrow_tab,
                );
                sub.ensure_active_tab_mounted(
                    &mut ctx.ui,
                    &ctx.host.language,
                    &tab.config,
                    tier,
                    self.narrow_tab,
                );
                sub.sync_bound_market_and_legs(
                    &mut ctx.ui,
                    focused_mkt.as_ref(),
                    tab.config.focused_leg_id.as_deref(),
                    translated_mkt.as_deref(),
                );
            }
        }

        if self.dirty.contains(DirtyFlags::BASE_CHART) {
            let sync_legend = self.dirty.contains(DirtyFlags::LEGEND);
            self.dirty.remove(DirtyFlags::BASE_CHART);
            self.dirty.remove(DirtyFlags::LEGEND);
            self.sync_base_chart(&tab.config, ctx, utc_offset, sync_legend);
        } else if self.dirty.contains(DirtyFlags::LEGEND) {
            self.dirty.remove(DirtyFlags::LEGEND);
            self.sync_legend_only(&tab.config, ctx);
        }

        if self.dirty.contains(DirtyFlags::HOVER_CHART) {
            self.dirty.remove(DirtyFlags::HOVER_CHART);
            self.dirty.remove(DirtyFlags::HOVER_CURSOR_Y);
            self.dirty.remove(DirtyFlags::RULER_ONLY);
            self.sync_hover_full(&tab.config, ctx, utc_offset);
        } else if self.dirty.contains(DirtyFlags::RULER_ONLY) {
            self.dirty.remove(DirtyFlags::RULER_ONLY);
            if let Some(ch) = &mut self.chart {
                let (pw, ph) = ch.plot_size(ctx.ui.window);
                ch.sync_ruler_overlay(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    self.ruler_eval.as_ref(),
                    pw,
                    ph,
                );
            }
        } else if self.dirty.contains(DirtyFlags::HOVER_CURSOR_Y) {
            self.dirty.remove(DirtyFlags::HOVER_CURSOR_Y);
            if let Some((lx, ly)) = self.hover_local
                && let Some(ch) = &mut self.chart
            {
                ch.sync_hover_cursor_y_motion_only(ctx.ui.window, &ctx.ui.theme, lx, ly);
            }
        }

        let inspector_visible = match tier {
            BreakpointTier::Narrow => self.narrow_tab != NarrowViewTab::Chart,
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_open,
        };
        if inspector_visible {
            let active_sub = match tier {
                BreakpointTier::Narrow => self
                    .narrow_tab
                    .to_subpanel()
                    .unwrap_or(tab.config.subpanel_tab),
                BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_tab,
            };
            if let Some(sub) = &mut self.subpanel {
                sub.ensure_tab_mounted(&mut ctx.ui, &ctx.host.language, &tab.config, active_sub);
                match active_sub {
                    SubPanelTab::Outcomes if self.dirty.contains(DirtyFlags::OUTCOMES) => {
                        self.dirty.remove(DirtyFlags::OUTCOMES);
                        if let Some(ov) = sub.outcomes_mut() {
                            ov.sync(
                                &mut ctx.ui,
                                &ctx.host.language,
                                self.event_detail.as_ref(),
                                &self.series,
                                &tab.config,
                                &self.translations,
                                now_ms,
                            );
                        }
                    }
                    SubPanelTab::Book if self.dirty.contains(DirtyFlags::BOOK) => {
                        self.dirty.remove(DirtyFlags::BOOK);
                        if let Some(bv) = sub.book_mut() {
                            bv.set_overlay_state(
                                &mut ctx.ui,
                                &ctx.host.language,
                                self.book_overlay.clone(),
                            );
                            bv.sync(
                                ctx.ui.window,
                                &ctx.ui.theme,
                                &ctx.host.language,
                                &self.book_snapshot,
                                &tab.config,
                            );
                        }
                    }
                    SubPanelTab::Depth if self.dirty.contains(DirtyFlags::DEPTH) => {
                        self.dirty.remove(DirtyFlags::DEPTH);
                        if let Some(dv) = sub.depth_mut() {
                            dv.sync(
                                ctx.ui.window,
                                &ctx.ui.theme,
                                &self.book_snapshot,
                                tab.config.odds_unit,
                                &mut self.scene_scratch,
                            );
                        }
                    }
                    SubPanelTab::Trades if self.dirty.contains(DirtyFlags::TRADES) => {
                        self.dirty.remove(DirtyFlags::TRADES);
                        if let Some(tv) = sub.trades_mut() {
                            tv.sync_controls(ctx.ui.window, &ctx.ui.theme, &tab.config);
                            tv.sync(
                                ctx.ui.window,
                                &ctx.ui.theme,
                                &ctx.host.language,
                                &self.trades,
                                &tab.config,
                                utc_offset,
                            );
                        }
                    }
                    SubPanelTab::Rules if self.dirty.contains(DirtyFlags::RULES) => {
                        self.dirty.remove(DirtyFlags::RULES);
                        let focused = focused_market_of(self.event_detail.as_ref(), &tab.config);
                        if let Some(rv) = sub.rules_mut() {
                            rv.sync(
                                &mut ctx.ui,
                                &ctx.host.language,
                                self.event_detail.as_ref(),
                                focused,
                                utc_offset,
                                tab.config.ai_translate_enabled,
                                &self.translations,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn sync_legend_only(
        &mut self,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
    ) {
        let locale = ctx.host.language.current();
        let prob_scale = self.vig_scale_factor(config);
        let mut chips: Vec<LegendChipInfo> = Vec::with_capacity(MAX_PINNED_MARKETS);
        for leg in self.series.visible_legs() {
            let slot = self.series.color_slot(leg).unwrap_or(0);
            let color = ctx.ui.theme.series_color(usize::from(slot));
            let use_leg = self.use_leg_label(leg, config);
            let label =
                self.translated_series_label(leg, use_leg, config.ai_translate_enabled, locale);
            let latest = self
                .series
                .get(leg, config.range)
                .and_then(|b| b.latest_prob())
                .map(|p| clamp_f64(f64::from(p) * prob_scale, 0.0, 1.0));
            let value = latest.map_or_else(
                || SmolStr::new_static("--"),
                |p| format_odds(p, config.odds_unit),
            );
            let hidden = self.hidden_legs.contains(leg);
            let dimmed = self
                .hovered_legend_leg
                .as_ref()
                .is_some_and(|hl| hl != leg && !hidden);
            chips.push(LegendChipInfo {
                leg: leg.clone(),
                label,
                value,
                color,
                hidden,
                dimmed,
            });
        }
        if let Some(chart) = &mut self.chart {
            chart.sync_legend(ctx.ui.window, &ctx.ui.theme, &chips);
        }
    }

    fn sync_base_chart(
        &mut self,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        utc_offset: time::UtcOffset,
        sync_legend: bool,
    ) {
        let Some((pw, ph)) = self.chart.as_ref().map(|c| c.plot_size(ctx.ui.window)) else {
            return;
        };
        if !(pw > 1.0 && ph > 1.0) {
            if sync_legend {
                self.sync_legend_only(config, ctx);
            }
            return;
        }
        record_base_chart_build();

        let plot = compute_safe_plot_rect(pw, ph, 6.0, 4.0, 6.0, 4.0);

        let prob_scale = self.vig_scale_factor(config);

        if sync_legend {
            self.sync_legend_only(config, ctx);
        }

        if config.chart_mode == ChartMode::Distribution {
            let mut dist_scene = build_distribution_scene(
                self.cached_dist.as_ref(),
                plot,
                &ctx.ui.theme,
                &mut self.scene_scratch,
            );
            let ov = if dist_scene.is_empty {
                ChartOverlayState::Empty(ctx.text("widget.prediction_market.chart.dist_empty"))
            } else {
                ChartOverlayState::None
            };
            if let Some(chart) = &mut self.chart {
                chart.set_overlay_state(&mut ctx.ui, &ctx.host.language, ov);
                chart.sync_distribution_base(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    &mut dist_scene,
                    self.cached_dist.as_ref(),
                    pw,
                    ph,
                );
            }
            self.cached_base_scene = None;
            return;
        }

        let show_candles = config.show_candles && self.supports_candles(config);
        let mut inputs: Vec<SeriesSceneInput<'_>> = Vec::with_capacity(MAX_PINNED_MARKETS);
        for leg in self.series.visible_legs() {
            if self.hidden_legs.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, config.range) {
                let slot = self.series.color_slot(leg).unwrap_or(0);
                inputs.push(SeriesSceneInput {
                    leg,
                    label: SmolStr::new_static(""),
                    color_slot: slot,
                    buffer: buf,
                    prob_scale,
                });
            }
        }

        let bid_ask = match (
            self.book_snapshot.best_bid.and_then(|d| d.to_f64()),
            self.book_snapshot.best_ask.and_then(|d| d.to_f64()),
        ) {
            (Some(b), Some(a)) => Some((b, a)),
            _ => None,
        };
        let opts = BaseSceneOptions {
            scale: config.chart_scale,
            unit: config.odds_unit,
            curve_style: config.curve_style,
            show_candles,
            show_volume: config.show_volume,
            show_area: config.show_area,
            show_midline_50: config.show_midline_50,
            show_bid_ask_guides: config.show_bid_ask_guides,
            bid_ask,
            utc_offset,
        };

        let mut scene = build_base_scene(
            &inputs,
            &self.viewport,
            plot,
            &opts,
            &ctx.ui.theme,
            &ctx.host.language,
            &mut self.scene_scratch,
        );

        let ov = if !scene.is_empty {
            ChartOverlayState::None
        } else if self.series_loading {
            ChartOverlayState::Loading
        } else if let Some(err) = &self.series_error {
            ChartOverlayState::Error(err.clone())
        } else {
            ChartOverlayState::Empty(ctx.text("widget.prediction_market.no_series_data"))
        };
        let show_back_latest = !scene.is_empty && !self.viewport.is_following_latest;
        if let Some(chart) = &mut self.chart {
            chart.set_overlay_state(&mut ctx.ui, &ctx.host.language, ov);
            chart.sync_trend_base(
                ctx.ui.window,
                &ctx.ui.theme,
                &mut scene,
                pw,
                ph,
                show_back_latest,
            );
        }
        self.cached_base_scene = Some(scene);
        self.sync_book_projection_line(ctx);
    }

    fn sync_hover_full(
        &mut self,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        utc_offset: time::UtcOffset,
    ) {
        let Some((lx, ly)) = self.hover_local else {
            self.clear_hover_state(ctx);
            return;
        };
        let Some(base) = &self.cached_base_scene else {
            self.clear_hover_state(ctx);
            return;
        };
        if base.is_empty || config.chart_mode != ChartMode::Trend {
            self.clear_hover_state(ctx);
            return;
        }

        let locale = ctx.host.language.current();
        let prob_scale = self.vig_scale_factor(config);
        let mut inputs: Vec<SeriesSceneInput<'_>> = Vec::with_capacity(MAX_PINNED_MARKETS);
        for leg in self.series.visible_legs() {
            if self.hidden_legs.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, config.range) {
                let use_leg = self.use_leg_label(leg, config);
                inputs.push(SeriesSceneInput {
                    leg,
                    label: self.translated_series_label(
                        leg,
                        use_leg,
                        config.ai_translate_enabled,
                        locale,
                    ),
                    color_slot: self.series.color_slot(leg).unwrap_or(0),
                    buffer: buf,
                    prob_scale,
                });
            }
        }

        let Some(eval) = evaluate_hover(
            &inputs,
            base,
            lx,
            ly,
            false,
            None,
            config.odds_unit,
            utc_offset,
            &ctx.ui.theme,
            &ctx.host.language,
        ) else {
            self.clear_hover_state(ctx);
            return;
        };

        record_hover_update();
        self.last_hover_snapped_ts = Some(eval.snapped_ts_ms);
        self.hover_active = true;
        if let Some(chart) = &mut self.chart {
            let (pw, ph) = chart.plot_size(ctx.ui.window);
            chart.sync_hover_full(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &eval,
                self.ruler_eval.as_ref(),
                config.show_future_dimming,
                lx,
                ly,
                pw,
                ph,
            );
        }
    }

    fn peek_snapped_ts(&self, cursor_x: f32, range: PredictionRange) -> Option<i64> {
        let base = self.cached_base_scene.as_ref()?;
        if base.is_empty || !(base.plot.width.is_finite() && base.plot.width > 0.0) {
            return None;
        }
        let cx = clamp_f32(cursor_x, base.plot.x, base.plot.x + base.plot.width);
        let target_ts = base.viewport.x_to_ts(cx, base.plot)?.round() as i64;
        let mut best_ts = target_ts;
        let mut best_dist = i64::MAX;
        for leg in self.series.visible_legs() {
            if self.hidden_legs.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, range)
                && !buf.timestamps_ms.is_empty()
            {
                let ts_slice = &buf.timestamps_ms;
                let pos = ts_slice.partition_point(|&t| t < target_ts);
                let idx = if pos == 0 {
                    0
                } else if pos >= ts_slice.len() {
                    ts_slice.len() - 1
                } else if target_ts.abs_diff(ts_slice[pos - 1]) <= ts_slice[pos].abs_diff(target_ts)
                {
                    pos - 1
                } else {
                    pos
                };
                let cand = ts_slice[idx];
                let d = cand.abs_diff(target_ts) as i64;
                if d < best_dist {
                    best_dist = d;
                    best_ts = cand;
                }
            }
        }
        Some(best_ts)
    }

    fn compute_ruler_anchor(
        &self,
        x: f32,
        y: f32,
        range: PredictionRange,
    ) -> Option<RangeRulerAnchor> {
        let base = self.cached_base_scene.as_ref()?;
        if base.is_empty {
            return None;
        }
        let ts_ms = self.peek_snapped_ts(x, range)?;
        let sx = clamp_f32(
            base.viewport.ts_to_x(ts_ms, base.plot),
            base.plot.x,
            base.plot.x + base.plot.width,
        );
        let (prob, sy) = self.primary_prob_at_ts(ts_ms, range, y, base);
        Some(RangeRulerAnchor {
            ts_ms,
            prob,
            x: sx,
            y: sy,
        })
    }

    fn compute_ruler_eval(
        &self,
        anchor: RangeRulerAnchor,
        x: f32,
        y: f32,
        range: PredictionRange,
    ) -> Option<RangeRulerEval> {
        let base = self.cached_base_scene.as_ref()?;
        if base.is_empty {
            return None;
        }
        let end_ts = self.peek_snapped_ts(x, range)?;
        let end_x = clamp_f32(
            base.viewport.ts_to_x(end_ts, base.plot),
            base.plot.x,
            base.plot.x + base.plot.width,
        );
        let (end_prob, end_y) = self.primary_prob_at_ts(end_ts, range, y, base);
        let delta_pp = (end_prob - anchor.prob) * 100.0;
        let duration_ms = end_ts.saturating_sub(anchor.ts_ms);
        let days = (duration_ms.abs() as f64) / 86_400_000.0;
        let annualized_pp_per_day = if days > 1e-4 {
            let r = delta_pp / days;
            r.is_finite().then_some(r)
        } else {
            None
        };
        Some(RangeRulerEval {
            start_ts_ms: anchor.ts_ms,
            end_ts_ms: end_ts,
            start_prob: anchor.prob,
            end_prob,
            delta_pp,
            duration_ms,
            annualized_pp_per_day,
            start_x: anchor.x,
            end_x,
            start_y: anchor.y,
            end_y,
        })
    }

    fn primary_prob_at_ts(
        &self,
        ts_ms: i64,
        range: PredictionRange,
        fallback_y: f32,
        base: &BaseScene,
    ) -> (f64, f32) {
        for leg in self.series.visible_legs() {
            if self.hidden_legs.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, range)
                && !buf.timestamps_ms.is_empty()
            {
                let pos = buf.timestamps_ms.partition_point(|&t| t < ts_ms);
                let idx = pos.min(buf.probs.len().saturating_sub(1));
                let p = clamp_f64(f64::from(buf.probs[idx]), 0.0, 1.0);
                let py = base.y_transform.prob_to_y(p, base.plot);
                return (p, py);
            }
        }
        let cy = clamp_f32(fallback_y, base.plot.y, base.plot.y + base.plot.height);
        (base.y_transform.y_to_prob(cy, base.plot), cy)
    }

    fn sync_book_projection_line(&mut self, ctx: &mut WidgetContext<'_>) {
        let proj_y = match (self.projected_book_price, &self.cached_base_scene) {
            (Some(price), Some(base)) if !base.is_empty => {
                Some(base.y_transform.prob_to_y(price, base.plot))
            }
            _ => None,
        };
        if let Some(ch) = &mut self.chart {
            ch.sync_book_projection_line(ctx.ui.window, proj_y);
        }
    }

    fn clear_hover_state(&mut self, ctx: &mut WidgetContext<'_>) {
        self.hover_local = None;
        self.last_hover_snapped_ts = None;
        self.hover_active = false;
        if let Some(ch) = &mut self.chart {
            ch.clear_hover(ctx.ui.window, &ctx.ui.theme);
        }
    }

    fn resync_series_legs(
        &mut self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        if let Some(detail) = &self.event_detail {
            let _ = self.series.sync_event_detail(
                detail,
                &tab.config.pinned_market_ids,
                tab.config.drilldown_market_id.as_deref(),
            );
            if let Some(event) = Self::resolve_target_event(tab)
                && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
            {
                self.maybe_fetch_missing_series(&src, &event, &tab.config, false);
            }
        }
        self.dirty.insert(
            DirtyFlags::TOOLBAR
                | DirtyFlags::BASE_CHART
                | DirtyFlags::LEGEND
                | DirtyFlags::OUTCOMES
                | DirtyFlags::SUBPANEL_LAYOUT
                | DirtyFlags::STREAMS,
        );
    }

    fn reset_focused_book_trades(&mut self) {
        self.book.clear();
        self.book_snapshot = GroupedBookSnapshot::default();
        self.trades.clear();
        self.book_overlay = BookOverlayState::Ready;
        self.projected_book_price = None;
    }

    fn focused_market_fallback_prob(&self, config: &PredictionMarketTabConfig) -> Option<f64> {
        let mkt = self.focused_market(config)?;
        let leg = self.focused_leg_ref(config)?;
        mkt.legs
            .iter()
            .find(|l| l.leg == leg)
            .and_then(|l| l.probability)
            .and_then(|d| d.to_f64())
            .filter(|p| p.is_finite())
    }

    fn supports_candles(&self, config: &PredictionMarketTabConfig) -> bool {
        self.series.visible_legs().iter().any(|leg| {
            self.series
                .get(leg, config.range)
                .is_some_and(|b| !b.candles.is_empty())
        })
    }

    fn supports_vig(&self) -> bool {
        let Some(detail) = &self.event_detail else {
            return false;
        };
        detail.mutually_exclusive == Some(true)
            || (detail.markets.len() == 1 && detail.markets[0].legs.len() >= 2)
    }

    fn vig_scale_factor(&self, config: &PredictionMarketTabConfig) -> f64 {
        if !config.vig_normalized {
            return 1.0;
        }
        let Some(detail) = &self.event_detail else {
            return 1.0;
        };
        let (probs, is_binary) = overround_probs_for_detail(detail);
        compute_overround(detail.mutually_exclusive, &probs, is_binary)
            .filter(|o| o.sum_prob.is_finite() && o.sum_prob > 1e-12)
            .map_or(1.0, |o| 1.0 / o.sum_prob)
    }

    fn use_leg_label(&self, leg: &PredictionLegRef, config: &PredictionMarketTabConfig) -> bool {
        if config.drilldown_market_id.is_some() {
            return true;
        }
        let same_market_count = self
            .series
            .visible_legs()
            .iter()
            .filter(|l| l.market == leg.market)
            .count();
        if same_market_count > 1 {
            return true;
        }
        if self
            .event_detail
            .as_ref()
            .is_some_and(|d| d.markets.len() == 1)
            && let Some(lbl) = self.series.leg_label(leg)
            && !lbl.is_empty()
            && !lbl.eq_ignore_ascii_case("yes")
            && !lbl.eq_ignore_ascii_case("no")
        {
            return true;
        }
        false
    }

    fn translated_series_label(
        &self,
        leg: &PredictionLegRef,
        is_drilldown: bool,
        ai_translate: bool,
        locale: Locale,
    ) -> SmolStr {
        if ai_translate && !is_drilldown {
            let key = format_smolstr!("mkt:{}", leg.market.market_id);
            if let Some(t) = self.translations.get(locale, key.as_str()) {
                return SmolStr::new(t);
            }
        }
        self.series.display_series_label(leg, is_drilldown)
    }

    fn build_summary_data(
        &self,
        config: &PredictionMarketTabConfig,
        lang: &LanguageState,
        now_ms: i64,
    ) -> SummaryStripData {
        let Some(detail) = &self.event_detail else {
            return SummaryStripData {
                title: lang.text("widget.prediction_market.select_event"),
                oracle_status: PredictionOracleStatus::Active,
                resolved_outcome: None,
                headline: None,
                change_24h: None,
                volume_24h: None,
                liquidity: None,
                open_interest: None,
                overround: None,
                implied_apy: None,
                end_time_ms: None,
                has_external_url: false,
            };
        };

        let locale = lang.current();
        let title = if config.ai_translate_enabled {
            let k = format_smolstr!("ev:{}", detail.event.event_id);
            self.translations
                .get(locale, k.as_str())
                .map(SmolStr::new)
                .unwrap_or_else(|| detail.title.clone())
        } else {
            detail.title.clone()
        };

        let focused = self.focused_market(config);
        let oracle_status = if detail.oracle_status != PredictionOracleStatus::Active {
            detail.oracle_status
        } else {
            aggregate_oracle_status(detail.markets.iter().map(|m| m.oracle_status))
        };
        let resolved_outcome = focused.and_then(|m| m.resolved_outcome.clone());

        let fallback_prob = self.focused_market_fallback_prob(config).or_else(|| {
            self.series
                .visible_legs()
                .first()
                .and_then(|leg| self.series.get(leg, config.range))
                .and_then(|b| b.latest_prob())
                .map(f64::from)
        });
        let headline = self.book_snapshot.headline.or_else(|| {
            compute_headline_price(
                focused.and_then(|m| m.best_bid).and_then(|d| d.to_f64()),
                focused.and_then(|m| m.best_ask).and_then(|d| d.to_f64()),
                self.book_snapshot.last_trade_price,
                fallback_prob,
                focused.and_then(|m| m.tick_size).and_then(|d| d.to_f64()),
            )
        });

        let (probs, is_binary) = overround_probs_for_detail(detail);
        let overround = compute_overround(detail.mutually_exclusive, &probs, is_binary);

        let end_time_ms = focused
            .and_then(|m| m.end_time)
            .or(detail.end_time)
            .map(|t| t.as_i64());
        let implied_apy = match (headline, end_time_ms) {
            (Some(h), Some(end_ms)) => compute_implied_apy(h.price, now_ms, end_ms),
            _ => None,
        };

        SummaryStripData {
            title,
            oracle_status,
            resolved_outcome,
            headline,
            change_24h: focused
                .and_then(|m| m.change_24h)
                .and_then(|d| d.to_f64())
                .filter(|v| v.is_finite()),
            volume_24h: detail
                .volume_24h
                .or(detail.volume)
                .and_then(|d| d.to_f64())
                .filter(|v| v.is_finite()),
            liquidity: detail
                .liquidity
                .and_then(|d| d.to_f64())
                .filter(|v| v.is_finite()),
            open_interest: detail
                .open_interest
                .and_then(|d| d.to_f64())
                .filter(|v| v.is_finite()),
            overround,
            implied_apy,
            end_time_ms,
            has_external_url: self.resolve_external_url_from_detail(detail).is_some(),
        }
    }

    fn resolve_external_url(
        &self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
    ) -> Option<SmolStr> {
        if let Some(detail) = &self.event_detail {
            return self.resolve_external_url_from_detail(detail);
        }
        let ev = Self::resolve_target_event(tab)?;
        fallback_venue_url(&ev)
    }

    fn resolve_external_url_from_detail(&self, detail: &PredictionEventDetail) -> Option<SmolStr> {
        if let Some(url) = detail.external_url.as_ref()
            && !url.trim().is_empty()
        {
            return Some(url.clone());
        }
        fallback_venue_url(&detail.event)
    }
}

impl InstrumentTabBehavior for PredictionMarketBody {
    type TabConfig = PredictionMarketTabConfig;
    type TabWarm = PredictionMarketWarm;

    fn tab_label(
        &self,
        tab: &InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        host: &WidgetHost,
    ) -> SmolStr {
        let locale = host.language.current();
        if let Some(ev) = Self::resolve_target_event(tab) {
            if tab.config.ai_translate_enabled {
                let k = format_smolstr!("ev:{}", ev.event_id);
                if let Some(t) = self.translations.get(locale, k.as_str()) {
                    return SmolStr::new(t);
                }
            }
            if let Some(detail) = &self.event_detail
                && detail.event == ev
            {
                return detail.title.clone();
            }
            if let Some(warm) = &tab.warm
                && let Some(detail) = &warm.event_detail
                && detail.event == ev
            {
                return detail.title.clone();
            }
            return ev.event_id;
        }
        host.language.text("widget.prediction_market.scanner.title")
    }

    fn accepts_instrument(
        &self,
        selection: &InstrumentSelection,
        _capability: InstrumentCapabilitySpec,
        _ctx: &WidgetContext<'_>,
    ) -> bool {
        let route = &selection.listing.route;
        if !venues_supporting_mask(CapabilityId::PredictionEvents).contains(route.venue) {
            return false;
        }
        let scope = route.scope.as_str();
        let sym = selection.listing.symbol.as_str();
        scope == "predict"
            || scope == "outcome-core"
            || scope.starts_with("outcome-venue/")
            || (scope == "core-perp" && (sym.starts_with("q:") || sym.starts_with("o:")))
    }

    fn on_tab_selection_changed(
        &self,
        _previous: Option<&InstrumentSelection>,
        next: &InstrumentSelection,
        config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
        config.mode = WidgetMode::Monitor;
        config.event = Some(event_ref_from_selection(next));
        config.pinned_market_ids.clear();
        config.focused_market_id = None;
        config.focused_leg_id = None;
        config.drilldown_market_id = None;
        config.active_group = None;
        config.chart_mode = ChartMode::Trend;
    }

    fn sanitize_tab_config(
        &self,
        selection: &InstrumentSelection,
        config: &mut Self::TabConfig,
        _ctx: &WidgetContext<'_>,
    ) {
        let had_event = config.event.is_some();
        *config = config.clone().sanitized();
        if !had_event {
            config.event = Some(event_ref_from_selection(selection));
            config.mode = WidgetMode::Monitor;
        }
    }

    fn on_pick_requested(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        is_active: bool,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        tab.config.mode = WidgetMode::Scanner;
        if is_active {
            self.chrome.close_popovers(ctx.ui.window);
            self.service.stop_monitor_streams();
            self.clear_hover_state(ctx);
            self.ensure_mode_views(WidgetMode::Scanner, &tab.config, ctx);
            if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                let _ = self.service.fetch_scanner_venues(
                    &src,
                    &ctx.host.venue_states,
                    &tab.config.scanner,
                );
            }
            self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
        }
        self.tabs_dirty = true;
        ctx.mark_config_dirty();
        true
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        tab.config = tab.config.clone().sanitized();
        if tab.selection.is_some() && tab.config.event.is_none() {
            tab.config.event = tab.selection.as_ref().map(event_ref_from_selection);
        }
        if tab.config.event.is_some()
            && tab.selection.is_none()
            && tab.config.mode == WidgetMode::Monitor
        {
            tab.selection = tab.config.event.as_ref().map(selection_from_event_ref);
        }

        self.hidden_legs.clear();
        self.hovered_legend_leg = None;
        self.ruler_anchor = None;
        self.ruler_eval = None;
        self.projected_book_price = None;
        self.cached_base_scene = None;
        self.book.clear();
        self.book_overlay = BookOverlayState::Ready;
        self.series_loading = false;
        self.series_error = None;
        self.clear_hover_state(ctx);

        if let Some(warm) = tab.warm.take() {
            self.event_detail = warm.event_detail;
            self.series = warm.series;
            self.viewport = warm.viewport;
            self.translations = warm.translations;
            if !warm.scanner.entries().is_empty() {
                self.scanner = warm.scanner;
            }
            self.book_snapshot = warm.book_snapshot;
            self.trades = warm.trades;
        } else {
            self.event_detail = None;
            self.series.clear();
            self.viewport.clear();
            self.book_snapshot = GroupedBookSnapshot::default();
            self.trades.clear();
        }

        self.trades.set_min_notional(tab.config.trade_min_notional);
        self.cached_dist = self
            .event_detail
            .as_ref()
            .and_then(|d| detect_implied_distribution(&d.markets, tab.config.vig_normalized));

        self.ensure_mode_views(tab.config.mode, &tab.config, ctx);
        if let Some(ch) = &self.chart {
            ch.set_ruler_mode_flag(tab.config.ruler_active);
        }

        match tab.config.mode {
            WidgetMode::Scanner => {
                tab.status = WidgetStatusState::Ready;
                tab.has_content = true;
                if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                    let _ = self.service.fetch_scanner_venues(
                        &src,
                        &ctx.host.venue_states,
                        &tab.config.scanner,
                    );
                }
            }
            WidgetMode::Monitor => {
                self.start_monitor_fetches(tab, ctx, false);
            }
        }
        self.dirty = DirtyFlags::ALL;
        self.flush_dirty(tab, ctx);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.chrome.close_popovers(ctx.ui.window);
        self.clear_hover_state(ctx);
        self.service.stop_monitor_streams();

        tab.warm = Some(PredictionMarketWarm {
            event_detail: self.event_detail.take(),
            series: std::mem::take(&mut self.series),
            viewport: self.viewport,
            translations: std::mem::take(&mut self.translations),
            scanner: std::mem::take(&mut self.scanner),
            book_snapshot: std::mem::take(&mut self.book_snapshot),
            trades: std::mem::take(&mut self.trades),
        });
        self.cached_dist = None;
        self.cached_base_scene = None;
        self.book.clear();
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.seen_venue_gen {
            self.seen_venue_gen = venue_gen;
            match active_tab.config.mode {
                WidgetMode::Scanner => {
                    if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                        let _ = self.service.fetch_scanner_venues(
                            &src,
                            &ctx.host.venue_states,
                            &active_tab.config.scanner,
                        );
                    }
                    self.dirty.insert(DirtyFlags::SCANNER);
                }
                WidgetMode::Monitor => {
                    self.start_monitor_fetches(active_tab, ctx, false);
                    self.dirty.insert(DirtyFlags::ALL);
                }
            }
        }

        if active_tab.config.mode == WidgetMode::Scanner
            && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
        {
            let _ = self.service.poll_scanner_auto_refresh(
                ctx.is_visible(),
                &src,
                &ctx.host.venue_states,
                &active_tab.config.scanner,
            );
        }

        self.drain_service_events(active_tab, ctx);
        self.drain_view_actions(active_tab, ctx);

        let now_ms = self.clock.now_ms();
        let now_sec = now_ms / 1_000;
        if now_sec != self.last_countdown_sec {
            self.last_countdown_sec = now_sec;
            if active_tab.config.mode == WidgetMode::Monitor {
                let end_ms = self
                    .focused_market(&active_tab.config)
                    .and_then(|m| m.end_time)
                    .or_else(|| self.event_detail.as_ref().and_then(|d| d.end_time))
                    .map(|t| t.as_i64());
                self.chrome.sync_countdown_only(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    end_ms,
                    now_ms,
                );
            } else {
                self.scanner.recompute_time_keys(now_ms);
                self.dirty.insert(DirtyFlags::SCANNER);
            }
        }

        self.check_layout_rects(active_tab, ctx.ui.window);
        self.flush_dirty(active_tab, ctx);
    }

    fn take_tabs_dirty(&mut self) -> bool {
        let d = self.tabs_dirty;
        self.tabs_dirty = false;
        d
    }

    fn retry_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        match active_tab.config.mode {
            WidgetMode::Scanner => {
                if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                    let _ = self.service.fetch_scanner_venues(
                        &src,
                        &ctx.host.venue_states,
                        &active_tab.config.scanner,
                    );
                }
                self.dirty.insert(DirtyFlags::SCANNER);
            }
            WidgetMode::Monitor => {
                self.start_monitor_fetches(active_tab, ctx, true);
            }
        }
        self.check_layout_rects(active_tab, ctx.ui.window);
        self.flush_dirty(active_tab, ctx);
    }

    fn on_theme_or_locale(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.chrome.apply_theme_or_locale(
            ctx.ui.window,
            &ctx.ui.theme,
            &ctx.host.language,
            &active_tab.config,
        );
        if let Some(sv) = &mut self.scanner_view {
            sv.apply_theme_or_locale(&mut ctx.ui, &ctx.host.language);
        }
        if let Some(ch) = &mut self.chart {
            ch.apply_theme_or_locale(&mut ctx.ui, &ctx.host.language);
        }
        if let Some(sub) = &mut self.subpanel {
            sub.apply_theme_or_locale(
                &mut ctx.ui,
                &ctx.host.language,
                &active_tab.config,
                self.narrow_tab,
            );
        }
        self.trigger_translation_if_enabled(&active_tab.config, ctx);
        self.dirty = DirtyFlags::ALL;
        self.check_layout_rects(active_tab, ctx.ui.window);
        self.flush_dirty(active_tab, ctx);
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.service.shutdown();
        self.chrome.close_popovers(ctx.ui.window);
        if let Some(ch) = &mut self.chart {
            ch.unmount(ctx.ui.window);
        }
        if let Some(sub) = &mut self.subpanel {
            sub.unmount(ctx.ui.window);
        }
    }
}

fn overround_probs_for_detail(detail: &PredictionEventDetail) -> (Vec<f64>, bool) {
    if detail.markets.len() == 1 {
        let m = &detail.markets[0];
        let probs = m
            .legs
            .iter()
            .filter_map(|l| l.probability.and_then(|d| d.to_f64()))
            .collect();
        return (probs, m.legs.len() == 2);
    }
    let probs = detail
        .markets
        .iter()
        .filter_map(|m| {
            let leg = primary_leg_of_market(m)?;
            m.legs
                .iter()
                .find(|l| l.leg == leg)
                .and_then(|l| l.probability)
                .and_then(|d| d.to_f64())
        })
        .collect();
    (probs, false)
}

fn focused_market_of<'a>(
    detail: Option<&'a PredictionEventDetail>,
    config: &PredictionMarketTabConfig,
) -> Option<&'a PredictionMarket> {
    let detail = detail?;
    if let Some(drill) = config.drilldown_market_id.as_deref()
        && let Some(m) = detail
            .markets
            .iter()
            .find(|m| m.market.market_id.as_str() == drill)
    {
        return Some(m);
    }
    if let Some(fid) = config.focused_market_id.as_deref()
        && let Some(m) = detail
            .markets
            .iter()
            .find(|m| m.market.market_id.as_str() == fid)
    {
        return Some(m);
    }
    detail.markets.first()
}

fn event_ref_from_selection(sel: &InstrumentSelection) -> PredictionEventRef {
    PredictionEventRef {
        route: sel.listing.route.clone(),
        event_id: sel.listing.symbol.clone(),
    }
}

fn selection_from_event_ref(ev: &PredictionEventRef) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(ev.route.clone(), ev.event_id.clone()))
}

fn fallback_venue_url(ev: &PredictionEventRef) -> Option<SmolStr> {
    if ev.event_id.is_empty() {
        return None;
    }
    match ev.route.venue {
        VenueId::Polymarket => Some(format_smolstr!(
            "https://polymarket.com/event/{}",
            ev.event_id
        )),
        VenueId::Kalshi => Some(format_smolstr!(
            "https://kalshi.com/markets/{}",
            ev.event_id
        )),
        VenueId::Hyperliquid => Some(SmolStr::new_static("https://app.hyperliquid.xyz/")),
        _ => None,
    }
}

fn push_translation_failure_toast(ctx: &WidgetContext<'_>, failure: &TranslationFailureKind) {
    let key = match failure {
        TranslationFailureKind::Unavailable => "widget.prediction_market.ai.toast_unavailable",
        TranslationFailureKind::ModelUnset => "widget.prediction_market.ai.toast_model_unset",
        TranslationFailureKind::Failed(_) => "widget.prediction_market.ai.toast_failed",
    };
    ctx.push_toast(ToastItem::new(ToastTone::Warning, ctx.text(key)));
}
