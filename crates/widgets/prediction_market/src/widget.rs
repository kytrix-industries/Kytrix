use std::{any::Any, rc::Rc, sync::Arc};

use ahash::AHashSet;
use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use data_core::{
    decimal::Decimal,
    translation::{LocalTranslationService, LocalTranslationStatus},
};
use i18n::locale::Locale;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentSelection, ListingKey},
    ports::MarketDataSource,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionLegRef, PredictionMarket,
        PredictionOracleStatus, PredictionOrderBookUpdate, PredictionRange,
        aggregate_oracle_status,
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
        ChartMode, DetailTab, MAX_PINNED_MARKETS, NarrowTab, PREDICTION_VENUES, PinToggleResult,
        PredictionMarketTabConfig, PrimarySubpanelTab, SubPanelDock, WidgetMode,
    },
    distribution::{ImpliedDistribution, detect_implied_distribution},
    math::format_odds,
    quant::{compute_headline_price, compute_implied_apy, compute_overround},
    scene::{
        BaseScene, BaseSceneOptions, CurveSampleCtx, PredictionSceneScratch, RangeRulerAnchor,
        RangeRulerEval, SeriesSceneInput, build_base_scene, build_distribution_scene,
        evaluate_hover, sample_series_at_ts, snap_hover_timestamp,
    },
    service::{
        PredictionMarketService, PredictionServiceEvent, SeriesSlotKind, TranslationFailureKind,
        TranslationRequestOutcome,
    },
    store::{
        DEFAULT_BOOK_WINDOW_ROWS, GroupedBookSnapshot, PredictionBookEngine, PredictionMarketWarm,
        ScannerStore, SeriesStore, TradeTapeRing, TranslationCache, VenueScannerStatus,
        primary_leg_of_market,
    },
    view::{
        actions::{
            ActionSink, ChartSurfaceId, TelemetrySnapshot, ViewAction, new_action_sink,
            record_base_chart_build, record_detail_base_chart_build, record_detail_hover_update,
            record_hover_update, telemetry_base_chart_builds, telemetry_detail_base_chart_builds,
            telemetry_detail_hover_updates, telemetry_detail_panel_mounts, telemetry_hover_updates,
            telemetry_scanner_mounts, telemetry_series_clones, telemetry_snapshot,
            telemetry_subpanel_mounts, telemetry_toolbar_rebuilds,
        },
        book::BookOverlayState,
        chart_surface::{ChartOverlayState, ChartSurface, LegendChipInfo},
        chrome::{ChartOptionsAvailability, ChromeView, SummaryStripData},
        outcomes::OutcomesOverlayState,
        rules::RulesOverlayState,
        scanner::ScannerView,
        subpanel::SubPanelContainer,
        text_sync::MAX_VIRTUAL_POOL_SLOTS,
    },
    viewport::{
        BreakpointTier, ChartViewport, DetailHostMode, DetailInlineDock, DetailInlinePrefs,
        can_toggle_detail_inline_dock, clamp_detail_bottom_height, clamp_detail_right_width,
        compute_safe_plot_rect, resolve_detail_host_mode, resolve_detail_inline_tier,
    },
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
    const MAIN_BASE_CHART: Self = Self(1 << 3);
    const MAIN_HOVER_CHART: Self = Self(1 << 4);
    const MAIN_HOVER_CURSOR_Y: Self = Self(1 << 5);
    const MAIN_RULER_ONLY: Self = Self(1 << 6);
    const MAIN_LEGEND: Self = Self(1 << 7);
    const DETAIL_BASE_CHART: Self = Self(1 << 8);
    const DETAIL_HOVER_CHART: Self = Self(1 << 9);
    const DETAIL_HOVER_CURSOR_Y: Self = Self(1 << 10);
    const DETAIL_RULER_ONLY: Self = Self(1 << 11);
    const DETAIL_LEGEND: Self = Self(1 << 12);
    const SUBPANEL_LAYOUT: Self = Self(1 << 13);
    const OUTCOMES: Self = Self(1 << 14);
    const BOOK: Self = Self(1 << 15);
    const DEPTH: Self = Self(1 << 16);
    const TRADES: Self = Self(1 << 17);
    const RULES: Self = Self(1 << 18);
    const STREAMS: Self = Self(1 << 19);
    const POPOVER_SYNC: Self = Self(1 << 20);
    const ALL: Self = Self((1 << 21) - 1);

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

    const fn base_chart(surface: ChartSurfaceId) -> Self {
        match surface {
            ChartSurfaceId::Main => Self::MAIN_BASE_CHART,
            ChartSurfaceId::Detail => Self::DETAIL_BASE_CHART,
        }
    }

    const fn hover_chart(surface: ChartSurfaceId) -> Self {
        match surface {
            ChartSurfaceId::Main => Self::MAIN_HOVER_CHART,
            ChartSurfaceId::Detail => Self::DETAIL_HOVER_CHART,
        }
    }

    const fn hover_cursor_y(surface: ChartSurfaceId) -> Self {
        match surface {
            ChartSurfaceId::Main => Self::MAIN_HOVER_CURSOR_Y,
            ChartSurfaceId::Detail => Self::DETAIL_HOVER_CURSOR_Y,
        }
    }

    const fn ruler_only(surface: ChartSurfaceId) -> Self {
        match surface {
            ChartSurfaceId::Main => Self::MAIN_RULER_ONLY,
            ChartSurfaceId::Detail => Self::DETAIL_RULER_ONLY,
        }
    }

    const fn legend(surface: ChartSurfaceId) -> Self {
        match surface {
            ChartSurfaceId::Main => Self::MAIN_LEGEND,
            ChartSurfaceId::Detail => Self::DETAIL_LEGEND,
        }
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

#[derive(Default)]
struct ChartRuntimeState {
    viewport: ChartViewport,
    cached_base_scene: Option<BaseScene>,
    hidden_legs: AHashSet<PredictionLegRef>,
    hovered_legend_leg: Option<PredictionLegRef>,
    hover_local: Option<(f32, f32)>,
    last_hover_snapped_ts: Option<i64>,
    hover_active: bool,
    ruler_anchor: Option<RangeRulerAnchor>,
    ruler_eval: Option<RangeRulerEval>,
    xaxis_stretch_bounds: Option<(f64, f64)>,
    series_loading: bool,
    loading_range: Option<PredictionRange>,
    series_error: Option<SmolStr>,
}

impl ChartRuntimeState {
    fn reset_all(&mut self) {
        self.viewport.clear();
        self.cached_base_scene = None;
        self.hidden_legs.clear();
        self.hovered_legend_leg = None;
        self.hover_local = None;
        self.last_hover_snapped_ts = None;
        self.hover_active = false;
        self.ruler_anchor = None;
        self.ruler_eval = None;
        self.xaxis_stretch_bounds = None;
        self.series_loading = false;
        self.loading_range = None;
        self.series_error = None;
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
    translations: TranslationCache,
    event_detail: Option<PredictionEventDetail>,
    cached_dist: Option<ImpliedDistribution>,
    main_chart: ChartRuntimeState,
    detail_chart: ChartRuntimeState,
    scene_scratch: PredictionSceneScratch,
    events_scratch: Vec<PredictionServiceEvent>,
    projected_book_price: Option<f64>,
    body_width: f32,
    body_height: f32,
    subpanel_body_w: f32,
    subpanel_body_h: f32,
    detail_modal_requested: bool,
    detail_host_mode: DetailHostMode,
    detail_inline_prefs: DetailInlinePrefs,
    narrow_tab: NarrowTab,
    dirty: DirtyFlags,
    pending_post_layout_sync: bool,
    post_layout_pass: u8,
    seen_venue_gen: u64,
    last_countdown_sec: i64,
    last_whale_cue_ms: Option<i64>,
    event_detail_loading: bool,
    event_detail_error: Option<SmolStr>,
    scanner_manual_refreshing: bool,
    book_overlay: BookOverlayState,
    book_loading: bool,
    trades_loading: bool,
    trades_error: Option<SmolStr>,
    last_book_window_rows: usize,
    translation_status: LocalTranslationStatus,
    pending_translate_after_load: bool,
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

    pub fn detail_panel_mounts(&self) -> u64 {
        telemetry_detail_panel_mounts()
    }

    pub fn base_chart_builds(&self) -> u64 {
        telemetry_base_chart_builds()
    }

    pub fn detail_base_chart_builds(&self) -> u64 {
        telemetry_detail_base_chart_builds()
    }

    pub fn hover_updates(&self) -> u64 {
        telemetry_hover_updates()
    }

    pub fn detail_hover_updates(&self) -> u64 {
        telemetry_detail_hover_updates()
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
        &self.body.main_chart.viewport
    }

    pub const fn detail_viewport(&self) -> &ChartViewport {
        &self.body.detail_chart.viewport
    }

    pub const fn detail_host_mode(&self) -> DetailHostMode {
        self.body.detail_host_mode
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

    pub fn detail_chart_surface(&self) -> Option<&ChartSurface> {
        self.body
            .subpanel
            .as_ref()
            .and_then(SubPanelContainer::detail_chart)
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

    fn on_layout_ready(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_layout_ready(&mut self.body, ctx);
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
        let mut service = PredictionMarketService::new(
            ctx.host.runtime.clone(),
            ctx.host.dispatcher.clone(),
            Arc::clone(&clock),
        );
        let translation_status =
            if let Some(tr_svc) = ctx.host.service::<dyn LocalTranslationService>() {
                let st = tr_svc.status();
                service.start_translation_status(tr_svc);
                st
            } else {
                LocalTranslationStatus::Unavailable
            };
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
            translations: TranslationCache::new(),
            event_detail: None,
            cached_dist: None,
            main_chart: ChartRuntimeState::default(),
            detail_chart: ChartRuntimeState::default(),
            scene_scratch: PredictionSceneScratch::default(),
            events_scratch: Vec::with_capacity(32),
            projected_book_price: None,
            body_width: vp.width.0.max(320.0),
            body_height: vp.height.0.max(260.0),
            subpanel_body_w: 0.0,
            subpanel_body_h: 0.0,
            detail_modal_requested: false,
            detail_host_mode: DetailHostMode::Hidden,
            detail_inline_prefs: DetailInlinePrefs::default(),
            narrow_tab: NarrowTab::Trend,
            dirty: DirtyFlags::ALL,
            pending_post_layout_sync: false,
            post_layout_pass: 0,
            seen_venue_gen: ctx.host.venue_tracker_generation(),
            last_countdown_sec: now_sec,
            last_whale_cue_ms: None,
            event_detail_loading: false,
            event_detail_error: None,
            scanner_manual_refreshing: false,
            book_overlay: BookOverlayState::Loading,
            book_loading: false,
            trades_loading: false,
            trades_error: None,
            last_book_window_rows: DEFAULT_BOOK_WINDOW_ROWS,
            translation_status,
            pending_translate_after_load: false,
            translating: false,
            tabs_dirty: false,
            pending_tab_op: None,
        }
    }

    fn chart_state(&self, surface: ChartSurfaceId) -> &ChartRuntimeState {
        match surface {
            ChartSurfaceId::Main => &self.main_chart,
            ChartSurfaceId::Detail => &self.detail_chart,
        }
    }

    fn chart_state_mut(&mut self, surface: ChartSurfaceId) -> &mut ChartRuntimeState {
        match surface {
            ChartSurfaceId::Main => &mut self.main_chart,
            ChartSurfaceId::Detail => &mut self.detail_chart,
        }
    }

    fn chart_surface_mut(&mut self, surface: ChartSurfaceId) -> Option<&mut ChartSurface> {
        match surface {
            ChartSurfaceId::Main => self.chart.as_mut(),
            ChartSurfaceId::Detail => self
                .subpanel
                .as_mut()
                .and_then(SubPanelContainer::detail_chart_mut),
        }
    }

    fn legs_for_surface(&self, surface: ChartSurfaceId) -> &[PredictionLegRef] {
        match surface {
            ChartSurfaceId::Main => self.series.visible_legs(),
            ChartSurfaceId::Detail => self.series.detail_visible_legs(),
        }
    }

    fn color_slot_for_surface(
        &self,
        surface: ChartSurfaceId,
        leg: &PredictionLegRef,
    ) -> Option<u8> {
        match surface {
            ChartSurfaceId::Main => self.series.color_slot(leg),
            ChartSurfaceId::Detail => self.series.detail_color_slot(leg),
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
                if let Some(ch) = &mut self.chart {
                    ch.suspend_loading(ctx.ui.window);
                }
                if let Some(sub) = &mut self.subpanel {
                    sub.suspend_all_loading(ctx.ui.window);
                }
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
                self.scanner_manual_refreshing = false;
                if let Some(sv) = &mut self.scanner_view {
                    sv.suspend_loading(ctx.ui.window);
                }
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
                    let mut chart = ChartSurface::mount(
                        sub.chart_slot(),
                        ChartSurfaceId::Main,
                        &mut ctx.ui,
                        &ctx.host.language,
                        Rc::clone(&self.actions),
                        ctx.host.dispatcher.clone(),
                    );
                    let compact_h = self.body_height.is_finite()
                        && self.body_height > 0.0
                        && self.body_height < 260.0;
                    chart.set_compact_legend(ctx.ui.window, &ctx.ui.theme, compact_h);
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

    fn detail_market(&self, config: &PredictionMarketTabConfig) -> Option<&PredictionMarket> {
        let detail = self.event_detail.as_ref()?;
        let mid = config.detail_market_id.as_deref()?;
        detail
            .markets
            .iter()
            .find(|m| m.market.market_id.as_str() == mid)
    }

    fn detail_leg_ref(&self, config: &PredictionMarketTabConfig) -> Option<PredictionLegRef> {
        let mkt = self.detail_market(config)?;
        if let Some(lid) = config.detail_leg_id.as_deref()
            && let Some(l) = mkt.legs.iter().find(|l| l.leg.leg_id.as_str() == lid)
        {
            return Some(l.leg.clone());
        }
        primary_leg_of_market(mkt)
    }

    fn summary_lead_market(&self) -> Option<&PredictionMarket> {
        summary_lead_market_of(self.event_detail.as_ref())
    }

    fn summary_leg_ref(&self) -> Option<PredictionLegRef> {
        self.summary_lead_market().and_then(primary_leg_of_market)
    }

    fn stream_target_leg(&self, config: &PredictionMarketTabConfig) -> Option<PredictionLegRef> {
        self.detail_leg_ref(config).or_else(|| {
            if config.show_bid_ask_guides || config.whale_sound_enabled {
                self.summary_leg_ref()
            } else {
                None
            }
        })
    }

    fn is_outcomes_visible(
        &self,
        config: &PredictionMarketTabConfig,
        tier: BreakpointTier,
    ) -> bool {
        if config.mode != WidgetMode::Monitor {
            return false;
        }
        match tier {
            BreakpointTier::Narrow => self.narrow_tab == NarrowTab::Outcomes,
            BreakpointTier::Medium | BreakpointTier::Wide => {
                config.subpanel_open && config.primary_tab == PrimarySubpanelTab::Outcomes
            }
        }
    }

    fn active_book_window_rows(&self, window: &ui::app::Window) -> usize {
        let required = self
            .subpanel
            .as_ref()
            .and_then(SubPanelContainer::book)
            .map_or(DEFAULT_BOOK_WINDOW_ROWS, |b| b.required_window_rows(window));
        required
            .saturating_add(4)
            .clamp(DEFAULT_BOOK_WINDOW_ROWS, MAX_VIRTUAL_POOL_SLOTS)
    }

    fn mark_scanner_venues_loading(&mut self, venues: Vec<VenueId>, manual: bool) {
        if venues.is_empty() {
            return;
        }
        for venue in venues {
            self.scanner
                .set_venue_status(venue, VenueScannerStatus::Loading);
        }
        if manual {
            self.scanner_manual_refreshing = true;
            self.dirty.insert(DirtyFlags::TOOLBAR);
        }
        if self.scanner.visible_len() == 0 {
            self.dirty.insert(DirtyFlags::SCANNER);
        }
    }

    fn effective_book_overlay(&self) -> BookOverlayState {
        match &self.book_overlay {
            BookOverlayState::NoOrderBook => BookOverlayState::NoOrderBook,
            BookOverlayState::Error(e) => BookOverlayState::Error(e.clone()),
            BookOverlayState::Loading => {
                if !self.book_snapshot.is_empty {
                    BookOverlayState::Ready
                } else {
                    BookOverlayState::Loading
                }
            }
            BookOverlayState::Empty | BookOverlayState::Ready => {
                if !self.book_snapshot.is_empty {
                    BookOverlayState::Ready
                } else if self.book_loading {
                    BookOverlayState::Loading
                } else {
                    BookOverlayState::Empty
                }
            }
        }
    }

    fn suspend_all_inner_loading(
        &mut self,
        window: &mut ui::app::Window,
        theme: &ui::theme::Theme,
    ) {
        self.chrome.suspend_loading(window, theme);
        if let Some(sv) = &mut self.scanner_view {
            sv.suspend_loading(window);
        }
        if let Some(ch) = &mut self.chart {
            ch.suspend_loading(window);
        }
        if let Some(sub) = &mut self.subpanel {
            sub.suspend_all_loading(window);
        }
    }

    fn sync_streams_for_monitor(
        &mut self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        if tab.config.mode != WidgetMode::Monitor {
            self.service.stop_monitor_streams();
            self.book_loading = false;
            self.trades_loading = false;
            return;
        }
        let Some(event) = Self::resolve_target_event(tab) else {
            self.service.stop_monitor_streams();
            self.book_loading = false;
            self.trades_loading = false;
            return;
        };
        if !ctx.host.venue_states.is_loaded(event.route.venue) {
            self.service.stop_monitor_streams();
            self.book_loading = false;
            self.trades_loading = false;
            return;
        }
        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            return;
        };

        let union_legs = self.series.union_active_legs();
        self.service.sync_series_stream(
            Arc::clone(&source),
            event.clone(),
            union_legs,
            tab.config.range,
        );

        let detail_visible = self.detail_host_mode != DetailHostMode::Hidden;
        let book_active = (detail_visible
            && matches!(tab.config.detail_tab, DetailTab::Book | DetailTab::Depth))
            || tab.config.show_bid_ask_guides;
        let trades_active = (detail_visible && tab.config.detail_tab == DetailTab::Trades)
            || tab.config.whale_sound_enabled;

        let all_legs: Vec<PredictionLegRef> = self
            .series
            .all_legs()
            .iter()
            .map(|l| l.leg.clone())
            .collect();

        match self.stream_target_leg(&tab.config) {
            Some(leg) => {
                let started_book = self.service.sync_book_subscription(
                    Arc::clone(&source),
                    event.clone(),
                    all_legs.clone(),
                    leg.clone(),
                    book_active,
                );
                if !book_active {
                    if self.book_loading {
                        self.book_loading = false;
                        self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                    }
                } else if started_book {
                    self.book_loading = true;
                    self.book_overlay = BookOverlayState::Loading;
                    self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                }
                let started_trades = self.service.sync_trades_subscription(
                    source,
                    event,
                    all_legs,
                    leg,
                    trades_active,
                );
                if !trades_active {
                    if self.trades_loading {
                        self.trades_loading = false;
                        self.dirty.insert(DirtyFlags::TRADES);
                    }
                } else if started_trades {
                    self.trades_loading = true;
                    self.trades_error = None;
                    self.dirty.insert(DirtyFlags::TRADES);
                }
            }
            None => {
                self.service.stop_book_subscription();
                self.book_loading = false;
                if self.event_detail.is_some() && self.detail_market(&tab.config).is_some() {
                    self.book_overlay = BookOverlayState::NoOrderBook;
                    self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                }
                self.service.stop_trades_subscription();
                self.trades_loading = false;
                self.trades_error = None;
            }
        }
    }

    fn start_monitor_fetches(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
        force_refetch: bool,
    ) {
        let Some(event) = Self::resolve_target_event(tab) else {
            self.event_detail_loading = false;
            self.event_detail_error = None;
            tab.status = WidgetStatusState::Ready;
            tab.has_content = true;
            return;
        };

        let venue = event.route.venue;
        let has_detail = self.event_detail.as_ref().is_some_and(|d| d.event == event);
        if !ctx.host.venue_states.is_loaded(venue) && !has_detail {
            self.event_detail_loading = false;
            self.event_detail_error = None;
            let state = ctx.host.venue_state(venue);
            if matches!(state, VenueLoadState::Loading) {
                tab.status = WidgetStatusState::Connecting;
            } else {
                let notice = venue_waiting_notice(
                    venue,
                    &state,
                    ctx.host.needs_credentials(venue),
                    &ctx.host.language,
                    None,
                );
                tab.status = WidgetStatusState::Waiting(notice);
            }
            tab.has_content = false;
            return;
        }

        let Some(source) = ctx.host.service::<dyn MarketDataSource>() else {
            if has_detail {
                tab.status = WidgetStatusState::Ready;
                tab.has_content = true;
            }
            return;
        };

        if !has_detail || force_refetch {
            self.event_detail_loading = true;
            self.event_detail_error = None;
            if !has_detail {
                tab.status = WidgetStatusState::Loading;
                tab.has_content = false;
            } else {
                tab.status = WidgetStatusState::Ready;
                tab.has_content = true;
            }
            self.main_chart.series_loading = true;
            self.main_chart.loading_range = Some(tab.config.range);
            self.main_chart.series_error = None;
            self.service
                .fetch_event_detail(Arc::clone(&source), event.clone());
        } else {
            self.event_detail_loading = false;
            self.event_detail_error = None;
            tab.status = WidgetStatusState::Ready;
            tab.has_content = true;
            self.maybe_fetch_missing_main_series(&source, &event, &tab.config, false);
            self.maybe_fetch_missing_detail_series(&source, &event, &tab.config, false);
            self.sync_streams_for_monitor(tab, ctx);
            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
        }
    }

    fn maybe_fetch_missing_main_series(
        &mut self,
        source: &Arc<dyn MarketDataSource>,
        event: &PredictionEventRef,
        config: &PredictionMarketTabConfig,
        force: bool,
    ) {
        let vis = self.series.visible_legs();
        if vis.is_empty() {
            self.main_chart.series_loading = false;
            self.main_chart.loading_range = None;
            self.main_chart.viewport.clear();
            return;
        }
        let to_fetch = if force {
            vis.to_vec()
        } else {
            self.series.missing_legs(vis, config.range)
        };
        if to_fetch.is_empty() {
            self.main_chart.series_loading = false;
            self.main_chart.loading_range = None;
            if let Some((lo, hi)) = self.series.visible_time_bounds(config.range) {
                self.main_chart.viewport.set_data_bounds(lo, hi);
            } else {
                self.main_chart.viewport.clear();
            }
            return;
        }
        self.main_chart.series_loading = true;
        self.main_chart.loading_range = Some(config.range);
        self.main_chart.series_error = None;
        self.service
            .fetch_series(Arc::clone(source), event.clone(), to_fetch, config.range);
    }

    fn maybe_fetch_missing_detail_series(
        &mut self,
        source: &Arc<dyn MarketDataSource>,
        event: &PredictionEventRef,
        config: &PredictionMarketTabConfig,
        force: bool,
    ) {
        let vis = self.series.detail_visible_legs();
        if vis.is_empty() {
            self.detail_chart.series_loading = false;
            self.detail_chart.loading_range = None;
            self.detail_chart.viewport.clear();
            return;
        }
        let to_fetch = if force {
            vis.to_vec()
        } else {
            self.series.missing_legs(vis, config.range)
        };
        if to_fetch.is_empty() {
            self.detail_chart.series_loading = false;
            self.detail_chart.loading_range = None;
            if let Some((lo, hi)) = self.series.detail_time_bounds(config.range) {
                self.detail_chart.viewport.set_data_bounds(lo, hi);
            } else {
                self.detail_chart.viewport.clear();
            }
            return;
        }
        self.detail_chart.series_loading = true;
        self.detail_chart.loading_range = Some(config.range);
        self.detail_chart.series_error = None;
        self.service
            .fetch_detail_series(Arc::clone(source), event.clone(), to_fetch, config.range);
    }

    fn maybe_auto_open_binary_detail(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        let tier = BreakpointTier::from_width(self.body_width);
        if !self.is_outcomes_visible(&tab.config, tier) {
            return;
        }
        if tab.config.detail_market_id.is_some() || tab.config.detail_dismissed_by_user {
            return;
        }
        let inline = resolve_detail_inline_tier(
            self.subpanel_body_w,
            self.subpanel_body_h,
            self.detail_inline_prefs,
        );
        if inline.mode == DetailHostMode::Hidden {
            return;
        }
        let Some(market_id) = self
            .event_detail
            .as_ref()
            .filter(|d| d.markets.len() == 1)
            .map(|d| d.markets[0].market.market_id.clone())
        else {
            return;
        };
        self.open_detail_market(tab, market_id, false, ctx);
    }

    fn open_detail_market(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        market_id: SmolStr,
        from_user_click: bool,
        ctx: &mut WidgetContext<'_>,
    ) {
        tab.config.detail_dismissed_by_user = false;
        let inline = resolve_detail_inline_tier(
            self.subpanel_body_w,
            self.subpanel_body_h,
            self.detail_inline_prefs,
        );
        if from_user_click && inline.mode == DetailHostMode::Hidden {
            self.detail_modal_requested = true;
        } else if inline.mode != DetailHostMode::Hidden {
            self.detail_modal_requested = false;
        }

        let changed = tab.config.detail_market_id.as_deref() != Some(market_id.as_str());
        if changed {
            tab.config.detail_market_id = Some(market_id);
            tab.config.detail_leg_id = None;
            self.clear_hover_state(ChartSurfaceId::Detail, ctx);
            self.detail_chart.reset_all();
            self.reset_detail_book_trades();
            if let Some(detail) = &self.event_detail {
                let _ = self
                    .series
                    .sync_detail_market(detail, tab.config.detail_market_id.as_deref());
            }
            if let Some(event) = Self::resolve_target_event(tab)
                && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
            {
                self.maybe_fetch_missing_detail_series(&src, &event, &tab.config, false);
            }
        } else if self.series.detail_visible_legs().is_empty()
            && let Some(detail) = &self.event_detail
        {
            let _ = self
                .series
                .sync_detail_market(detail, tab.config.detail_market_id.as_deref());
            if let Some(event) = Self::resolve_target_event(tab)
                && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
            {
                self.maybe_fetch_missing_detail_series(&src, &event, &tab.config, false);
            }
        }

        self.dirty.insert(
            DirtyFlags::SUBPANEL_LAYOUT
                | DirtyFlags::OUTCOMES
                | DirtyFlags::DETAIL_BASE_CHART
                | DirtyFlags::DETAIL_LEGEND
                | DirtyFlags::BOOK
                | DirtyFlags::DEPTH
                | DirtyFlags::TRADES
                | DirtyFlags::RULES
                | DirtyFlags::STREAMS
                | DirtyFlags::POPOVER_SYNC,
        );
        ctx.mark_config_dirty();
    }

    fn close_detail_panel(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.detail_modal_requested = false;
        tab.config.detail_market_id = None;
        tab.config.detail_leg_id = None;
        tab.config.detail_dismissed_by_user = true;
        if let Some(sub) = &mut self.subpanel {
            sub.close_detail_modal(ctx.ui.window);
            sub.clear_inline_detail_hover(ctx.ui.window, &ctx.ui.theme);
        }
        self.detail_chart.reset_all();
        self.series.clear_detail_legs();
        self.service.cancel_detail_series();
        self.reset_detail_book_trades();
        self.dirty.insert(
            DirtyFlags::SUBPANEL_LAYOUT
                | DirtyFlags::OUTCOMES
                | DirtyFlags::RULES
                | DirtyFlags::STREAMS
                | DirtyFlags::POPOVER_SYNC,
        );
        ctx.mark_config_dirty();
    }

    fn cancel_translation_state(&mut self) {
        let was_active = self.translating || self.pending_translate_after_load;
        self.service.cancel_translation();
        self.translating = false;
        self.pending_translate_after_load = false;
        if was_active {
            self.dirty.insert(DirtyFlags::TOOLBAR);
        }
    }

    fn revert_active_translate_toggle(
        &mut self,
        config: &mut PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
    ) {
        let changed = match config.mode {
            WidgetMode::Scanner => {
                let prev = config.scanner.ai_translate_enabled;
                config.scanner.ai_translate_enabled = false;
                prev
            }
            WidgetMode::Monitor => {
                let prev = config.ai_translate_enabled;
                config.ai_translate_enabled = false;
                prev
            }
        };
        if changed {
            ctx.mark_config_dirty();
            self.tabs_dirty = true;
            self.dirty.insert(
                DirtyFlags::TOOLBAR
                    | DirtyFlags::SCANNER
                    | DirtyFlags::SUMMARY
                    | DirtyFlags::MAIN_BASE_CHART
                    | DirtyFlags::MAIN_LEGEND
                    | DirtyFlags::DETAIL_BASE_CHART
                    | DirtyFlags::DETAIL_LEGEND
                    | DirtyFlags::SUBPANEL_LAYOUT
                    | DirtyFlags::OUTCOMES
                    | DirtyFlags::RULES,
            );
        } else {
            self.dirty.insert(DirtyFlags::TOOLBAR);
        }
    }

    fn collect_scanner_translation_items(
        &self,
        locale: Locale,
        window: &ui::app::Window,
    ) -> Vec<(SmolStr, String)> {
        let total = self.scanner.visible_len();
        if total == 0 {
            return Vec::new();
        }
        let vis_range = self
            .scanner_view
            .as_ref()
            .map_or(0..total, |sv| sv.visible_row_range(window, total));
        let mut items = Vec::new();
        let mut push_row = |row: usize| {
            if let Some(entry) = self.scanner.visible_entry(row) {
                let k = format_smolstr!("ev:{}", entry.card.event.event_id);
                if self.translations.get(locale, k.as_str()).is_none() {
                    items.push((k, entry.card.title.to_string()));
                }
            }
        };
        for row in vis_range.clone() {
            push_row(row);
        }
        for row in 0..vis_range.start {
            push_row(row);
        }
        for row in vis_range.end..total {
            push_row(row);
        }
        items
    }

    fn collect_monitor_translation_items(&self, locale: Locale) -> Vec<(SmolStr, String)> {
        let mut items = Vec::new();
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
        items
    }

    fn trigger_translation_if_enabled(
        &mut self,
        config: &mut PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        user_initiated: bool,
    ) {
        let enabled = match config.mode {
            WidgetMode::Scanner => config.scanner.ai_translate_enabled,
            WidgetMode::Monitor => config.ai_translate_enabled,
        };
        let locale = ctx.host.language.current();
        if !enabled || locale == Locale::En {
            self.cancel_translation_state();
            return;
        }
        let items = match config.mode {
            WidgetMode::Scanner => self.collect_scanner_translation_items(locale, ctx.ui.window),
            WidgetMode::Monitor => self.collect_monitor_translation_items(locale),
        };
        let translator = ctx.host.service::<dyn LocalTranslationService>();
        match self
            .service
            .request_translation(translator, locale, items, user_initiated)
        {
            TranslationRequestOutcome::NoOp => {
                let was_busy = self.translating || self.pending_translate_after_load;
                self.translating = false;
                self.pending_translate_after_load = false;
                if was_busy {
                    self.dirty.insert(DirtyFlags::TOOLBAR);
                }
            }
            TranslationRequestOutcome::LoadingModel => {
                self.pending_translate_after_load = true;
                self.translating = true;
                self.dirty.insert(DirtyFlags::TOOLBAR);
            }
            TranslationRequestOutcome::Started(_) => {
                self.pending_translate_after_load = false;
                self.translating = true;
                self.dirty.insert(DirtyFlags::TOOLBAR);
            }
            TranslationRequestOutcome::Failure(failure) => {
                self.translating = false;
                self.pending_translate_after_load = false;
                self.revert_active_translate_toggle(config, ctx);
                push_translation_failure_toast(ctx, &failure);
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
        let mut scanner_status_updated = false;
        let active_event = Self::resolve_target_event(tab);

        let mut events = std::mem::take(&mut self.events_scratch);
        for ev in events.drain(..) {
            match ev {
                PredictionServiceEvent::ScannerVenueLoaded { venue, page } => {
                    self.scanner.replace_venue_page(venue, page, now_ms);
                    scanner_dirty = true;
                    scanner_status_updated = true;
                }
                PredictionServiceEvent::ScannerVenueFailed { venue, error } => {
                    self.scanner.set_venue_status(
                        venue,
                        VenueScannerStatus::Error(SmolStr::new(error.to_string())),
                    );
                    scanner_status_updated = true;
                    self.dirty.insert(DirtyFlags::SCANNER);
                }
                PredictionServiceEvent::EventDetailLoaded { event, detail } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    let was_no_content = !tab.has_content;
                    self.event_detail_loading = false;
                    self.event_detail_error = None;
                    let _ = self
                        .series
                        .sync_event_detail(&detail, &tab.config.pinned_market_ids);
                    if let Some(mid) = tab.config.detail_market_id.as_deref()
                        && !detail
                            .markets
                            .iter()
                            .any(|m| m.market.market_id.as_str() == mid)
                    {
                        tab.config.detail_market_id = None;
                        tab.config.detail_leg_id = None;
                    }
                    if tab.config.detail_market_id.is_some() {
                        let _ = self
                            .series
                            .sync_detail_market(&detail, tab.config.detail_market_id.as_deref());
                    } else {
                        self.series.clear_detail_legs();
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
                    if was_no_content {
                        self.pending_post_layout_sync = true;
                        ctx.ui.window.request_post_layout_sync();
                    }
                    if let Some(source) = ctx.host.service::<dyn MarketDataSource>() {
                        self.maybe_fetch_missing_main_series(&source, &event, &tab.config, false);
                        self.maybe_fetch_missing_detail_series(&source, &event, &tab.config, false);
                    }
                    self.maybe_auto_open_binary_detail(tab, ctx);
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_LEGEND
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::DETAIL_LEGEND
                            | DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::RULES
                            | DirtyFlags::STREAMS
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                }
                PredictionServiceEvent::EventDetailFailed { event, error } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    let err_str = SmolStr::new(error.to_string());
                    self.event_detail_loading = false;
                    self.event_detail_error = Some(err_str.clone());
                    self.main_chart.series_loading = false;
                    self.main_chart.loading_range = None;
                    if self.event_detail.is_none() {
                        tab.status = WidgetStatusState::Failed(FailureSpec::new(
                            "prediction_detail",
                            LocalizedText::literal(err_str),
                        ));
                        tab.has_content = false;
                    } else {
                        self.dirty.insert(
                            DirtyFlags::MAIN_BASE_CHART | DirtyFlags::OUTCOMES | DirtyFlags::RULES,
                        );
                    }
                }
                PredictionServiceEvent::SeriesLoaded {
                    slot,
                    event,
                    range,
                    requested_legs,
                    series,
                } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    let touches_main = slot == SeriesSlotKind::Main
                        || requested_legs
                            .iter()
                            .any(|l| self.series.visible_legs().contains(l))
                        || series
                            .iter()
                            .any(|s| self.series.visible_legs().contains(&s.leg));
                    let touches_detail = slot == SeriesSlotKind::Detail
                        || requested_legs
                            .iter()
                            .any(|l| self.series.detail_visible_legs().contains(l))
                        || series
                            .iter()
                            .any(|s| self.series.detail_visible_legs().contains(&s.leg));

                    self.series.ingest_snapshot(range, &requested_legs, &series);

                    if range == tab.config.range {
                        if (slot == SeriesSlotKind::Main
                            || self
                                .series
                                .missing_legs(self.series.visible_legs(), range)
                                .is_empty())
                            && (self.main_chart.loading_range.is_none()
                                || self.main_chart.loading_range == Some(range))
                        {
                            self.main_chart.series_loading = false;
                            self.main_chart.loading_range = None;
                            if slot == SeriesSlotKind::Main {
                                self.main_chart.series_error = None;
                            }
                        }
                        if self
                            .series
                            .missing_legs(self.series.detail_visible_legs(), range)
                            .is_empty()
                            && (self.detail_chart.loading_range.is_none()
                                || self.detail_chart.loading_range == Some(range))
                        {
                            self.detail_chart.series_loading = false;
                            self.detail_chart.loading_range = None;
                            if slot == SeriesSlotKind::Detail {
                                self.detail_chart.series_error = None;
                            }
                        }

                        if touches_main {
                            if let Some((lo, hi)) = self.series.visible_time_bounds(range) {
                                self.main_chart.viewport.set_data_bounds(lo, hi);
                            } else {
                                self.main_chart.viewport.clear();
                            }
                            self.dirty.insert(
                                DirtyFlags::MAIN_BASE_CHART
                                    | DirtyFlags::MAIN_LEGEND
                                    | DirtyFlags::SUMMARY,
                            );
                        }
                        if touches_detail {
                            if let Some((lo, hi)) = self.series.detail_time_bounds(range) {
                                self.detail_chart.viewport.set_data_bounds(lo, hi);
                            } else {
                                self.detail_chart.viewport.clear();
                            }
                            self.dirty
                                .insert(DirtyFlags::DETAIL_BASE_CHART | DirtyFlags::DETAIL_LEGEND);
                        }
                        self.dirty.insert(DirtyFlags::POPOVER_SYNC);
                    }
                }
                PredictionServiceEvent::SeriesFailed {
                    slot,
                    event,
                    range,
                    error,
                } => {
                    if active_event.as_ref() != Some(&event) || range != tab.config.range {
                        continue;
                    }
                    let surface = match slot {
                        SeriesSlotKind::Main => ChartSurfaceId::Main,
                        SeriesSlotKind::Detail => ChartSurfaceId::Detail,
                    };
                    let st = self.chart_state_mut(surface);
                    st.series_loading = false;
                    st.loading_range = None;
                    st.series_error = Some(SmolStr::new(error.to_string()));
                    self.dirty.insert(DirtyFlags::base_chart(surface));
                }
                PredictionServiceEvent::SeriesLive { event, series } => {
                    if active_event.as_ref() != Some(&event) {
                        continue;
                    }
                    let summary_leg = self.summary_leg_ref();
                    let prev_summary_p = summary_leg
                        .as_ref()
                        .and_then(|l| self.series.get(l, tab.config.range))
                        .and_then(|b| b.latest_prob());
                    let prev_main: Vec<Option<f32>> = self
                        .series
                        .visible_legs()
                        .iter()
                        .map(|l| {
                            self.series
                                .get(l, tab.config.range)
                                .and_then(|b| b.latest_prob())
                        })
                        .collect();
                    let prev_detail: Vec<Option<f32>> = self
                        .series
                        .detail_visible_legs()
                        .iter()
                        .map(|l| {
                            self.series
                                .get(l, tab.config.range)
                                .and_then(|b| b.latest_prob())
                        })
                        .collect();
                    let touches_main = series
                        .iter()
                        .any(|s| self.series.visible_legs().contains(&s.leg));
                    let touches_detail = series
                        .iter()
                        .any(|s| self.series.detail_visible_legs().contains(&s.leg));

                    if self.series.ingest_live(tab.config.range, &series) {
                        if touches_main {
                            if let Some((lo, hi)) =
                                self.series.visible_time_bounds(tab.config.range)
                            {
                                self.main_chart.viewport.set_data_bounds(lo, hi);
                            }
                            self.dirty.insert(DirtyFlags::MAIN_BASE_CHART);
                            let main_legend_changed =
                                self.series.visible_legs().iter().zip(prev_main.iter()).any(
                                    |(l, &prev)| {
                                        self.series
                                            .get(l, tab.config.range)
                                            .and_then(|b| b.latest_prob())
                                            != prev
                                    },
                                );
                            if main_legend_changed {
                                self.dirty.insert(DirtyFlags::MAIN_LEGEND);
                            }
                        }
                        if touches_detail {
                            if let Some((lo, hi)) = self.series.detail_time_bounds(tab.config.range)
                            {
                                self.detail_chart.viewport.set_data_bounds(lo, hi);
                            }
                            self.dirty.insert(DirtyFlags::DETAIL_BASE_CHART);
                            let detail_legend_changed = self
                                .series
                                .detail_visible_legs()
                                .iter()
                                .zip(prev_detail.iter())
                                .any(|(l, &prev)| {
                                    self.series
                                        .get(l, tab.config.range)
                                        .and_then(|b| b.latest_prob())
                                        != prev
                                });
                            if detail_legend_changed {
                                self.dirty.insert(DirtyFlags::DETAIL_LEGEND);
                            }
                        }
                        let next_summary_p = summary_leg
                            .as_ref()
                            .and_then(|l| self.series.get(l, tab.config.range))
                            .and_then(|b| b.latest_prob());
                        if prev_summary_p != next_summary_p {
                            self.dirty.insert(DirtyFlags::SUMMARY);
                        }
                    }
                }
                PredictionServiceEvent::BookLoaded { leg, book } => {
                    let active_leg = self.stream_target_leg(&tab.config);
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.book_loading = false;
                    let win_rows = self
                        .active_book_window_rows(ctx.ui.window)
                        .max(self.last_book_window_rows);
                    self.last_book_window_rows = win_rows;
                    if self.book.apply_snapshot(&book) {
                        let fallback = self.stream_leg_fallback_prob(&tab.config);
                        self.book.group_into(
                            tab.config.book_grouping_mult,
                            win_rows,
                            fallback,
                            &mut self.book_snapshot,
                        );
                        if self.leg_matches_summary_lead(&leg) {
                            self.dirty.insert(DirtyFlags::SUMMARY);
                        }
                        if tab.config.show_bid_ask_guides {
                            self.dirty.insert(
                                DirtyFlags::MAIN_BASE_CHART | DirtyFlags::DETAIL_BASE_CHART,
                            );
                        }
                    }
                    self.book_overlay = if self.book_snapshot.is_empty {
                        BookOverlayState::Empty
                    } else {
                        BookOverlayState::Ready
                    };
                    self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                }
                PredictionServiceEvent::BookFailed { leg, error } => {
                    let active_leg = self.stream_target_leg(&tab.config);
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.book_loading = false;
                    self.book_overlay = match error {
                        MarketError::NoOrderBook => BookOverlayState::NoOrderBook,
                        other => BookOverlayState::Error(SmolStr::new(other.to_string())),
                    };
                    self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                }
                PredictionServiceEvent::BookLive { leg, updates } => {
                    let active_leg = self.stream_target_leg(&tab.config);
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    let has_positive_levels = updates.iter().any(|upd| match upd {
                        PredictionOrderBookUpdate::Replace { bids, asks, .. }
                        | PredictionOrderBookUpdate::Levels { bids, asks, .. } => bids
                            .iter()
                            .chain(asks.iter())
                            .any(|l| l.quantity > Decimal::ZERO),
                        PredictionOrderBookUpdate::TickSize { .. }
                        | PredictionOrderBookUpdate::LastTrade { .. } => false,
                    });
                    let was_loading = self.book_loading;
                    let win_rows = self
                        .active_book_window_rows(ctx.ui.window)
                        .max(self.last_book_window_rows);
                    self.last_book_window_rows = win_rows;
                    let prev_bbo = (
                        self.book.best_bid(),
                        self.book.best_ask(),
                        self.book.last_trade_price(),
                    );
                    let (ask_cut, bid_cut) = self.book_snapshot.window_cutoffs(win_rows);
                    let mut affects_window = false;
                    let mut any_applied = false;
                    for upd in &updates {
                        affects_window |= self.book.update_affects_window(upd, ask_cut, bid_cut);
                        any_applied |= self.book.apply_update(upd);
                    }
                    if has_positive_levels && !self.book.is_empty() {
                        self.book_loading = false;
                        self.book_overlay = BookOverlayState::Ready;
                    }
                    if any_applied && affects_window {
                        let fallback = self.stream_leg_fallback_prob(&tab.config);
                        self.book.group_into(
                            tab.config.book_grouping_mult,
                            win_rows,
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
                            if self.leg_matches_summary_lead(&leg) {
                                self.dirty.insert(DirtyFlags::SUMMARY);
                            }
                            if tab.config.show_bid_ask_guides {
                                self.dirty.insert(
                                    DirtyFlags::MAIN_BASE_CHART | DirtyFlags::DETAIL_BASE_CHART,
                                );
                            }
                        }
                    } else if was_loading && !self.book_loading {
                        self.dirty.insert(DirtyFlags::BOOK | DirtyFlags::DEPTH);
                    }
                }
                PredictionServiceEvent::TradesLoaded { leg, trades } => {
                    let active_leg = self.stream_target_leg(&tab.config);
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.trades_loading = false;
                    self.trades_error = None;
                    self.trades
                        .ingest_batch(&trades, tab.config.whale_threshold, false);
                    self.dirty.insert(DirtyFlags::TRADES);
                }
                PredictionServiceEvent::TradesFailed { leg, error } => {
                    let active_leg = self.stream_target_leg(&tab.config);
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    self.trades_loading = false;
                    if self.trades.is_empty() {
                        self.trades_error = Some(SmolStr::new(error.to_string()));
                    }
                    self.dirty.insert(DirtyFlags::TRADES);
                }
                PredictionServiceEvent::TradesLive { leg, trades } => {
                    let active_leg = self.stream_target_leg(&tab.config);
                    if active_leg.as_ref() != Some(&leg) {
                        continue;
                    }
                    let outcome =
                        self.trades
                            .ingest_batch(&trades, tab.config.whale_threshold, true);
                    if outcome.added_count > 0 {
                        self.trades_loading = false;
                        self.trades_error = None;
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
                PredictionServiceEvent::TranslationChunk {
                    locale,
                    generation,
                    items,
                } => {
                    if generation != self.service.translation_generation() {
                        continue;
                    }
                    self.translations.insert_batch(locale, items);
                    self.tabs_dirty = true;
                    self.dirty.insert(
                        DirtyFlags::SCANNER
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_LEGEND
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::DETAIL_LEGEND
                            | DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::RULES,
                    );
                }
                PredictionServiceEvent::TranslationCompleted { generation, .. } => {
                    if generation != self.service.translation_generation() {
                        continue;
                    }
                    self.translating = false;
                    self.dirty.insert(DirtyFlags::TOOLBAR);
                }
                PredictionServiceEvent::TranslationStatus {
                    generation,
                    failure,
                } => {
                    if generation != self.service.translation_generation() {
                        continue;
                    }
                    self.translating = false;
                    self.pending_translate_after_load = false;
                    self.revert_active_translate_toggle(&mut tab.config, ctx);
                    push_translation_failure_toast(ctx, &failure);
                }
                PredictionServiceEvent::TranslationRuntimeStatus(next) => {
                    if next == self.translation_status && !self.pending_translate_after_load {
                        continue;
                    }
                    self.translation_status = next;
                    if next.is_ready() {
                        if self.pending_translate_after_load {
                            self.pending_translate_after_load = false;
                            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                        }
                    } else if next.is_loading() {
                        if self.pending_translate_after_load {
                            self.translating = true;
                            self.dirty.insert(DirtyFlags::TOOLBAR);
                        }
                    } else {
                        let was_waiting = self.pending_translate_after_load;
                        let was_translating = self.translating;
                        self.cancel_translation_state();
                        let should_revert = was_waiting
                            || (was_translating
                                && matches!(
                                    next,
                                    LocalTranslationStatus::Unavailable
                                        | LocalTranslationStatus::ModelUnset
                                        | LocalTranslationStatus::ModelFileMissing
                                        | LocalTranslationStatus::Failed
                                ));
                        if should_revert {
                            self.revert_active_translate_toggle(&mut tab.config, ctx);
                            if let Some(failure) = failure_kind_from_status(next) {
                                push_translation_failure_toast(ctx, &failure);
                            }
                        }
                        if was_waiting || was_translating {
                            self.dirty.insert(DirtyFlags::TOOLBAR);
                        }
                    }
                }
                PredictionServiceEvent::SeriesGapDetected { .. }
                | PredictionServiceEvent::SeriesStreamStatus { .. }
                | PredictionServiceEvent::BookGapDetected { .. }
                | PredictionServiceEvent::BookStreamStatus { .. }
                | PredictionServiceEvent::TradesGapDetected { .. }
                | PredictionServiceEvent::TradesStreamStatus { .. } => {}
            }
        }
        self.events_scratch = events;

        if scanner_status_updated && self.scanner_manual_refreshing {
            let any_loading = PREDICTION_VENUES
                .iter()
                .any(|&v| matches!(self.scanner.venue_status(v), VenueScannerStatus::Loading));
            if !any_loading {
                self.scanner_manual_refreshing = false;
                self.dirty.insert(DirtyFlags::TOOLBAR);
            }
        }

        if scanner_dirty {
            self.scanner
                .apply_filter_and_sort(&tab.config.scanner, now_ms);
            self.dirty.insert(DirtyFlags::SCANNER | DirtyFlags::TOOLBAR);
            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
        }
    }

    fn apply_subpanel_body_resize(
        &mut self,
        w: f32,
        h: f32,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let nw = if w.is_finite() && w > 0.0 { w } else { 0.0 };
        let nh = if h.is_finite() && h > 0.0 { h } else { 0.0 };
        if (nw - self.subpanel_body_w).abs() > 0.5 || (nh - self.subpanel_body_h).abs() > 0.5 {
            self.subpanel_body_w = nw;
            self.subpanel_body_h = nh;
            self.maybe_auto_open_binary_detail(tab, ctx);
            self.dirty.insert(
                DirtyFlags::SUBPANEL_LAYOUT
                    | DirtyFlags::OUTCOMES
                    | DirtyFlags::STREAMS
                    | DirtyFlags::POPOVER_SYNC,
            );
            true
        } else {
            false
        }
    }

    fn handle_book_list_resized(
        &mut self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        let needed = self.active_book_window_rows(ctx.ui.window);
        if needed > self.last_book_window_rows && !self.book.is_empty() {
            self.last_book_window_rows = needed;
            let fallback = self.stream_leg_fallback_prob(&tab.config);
            self.book.group_into(
                tab.config.book_grouping_mult,
                needed,
                fallback,
                &mut self.book_snapshot,
            );
            self.dirty.insert(DirtyFlags::DEPTH);
        }
        self.dirty.insert(DirtyFlags::BOOK);
    }

    fn drain_post_layout_geometry_actions(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        let mut actions = self.actions.borrow_mut();
        if actions.is_empty() {
            return false;
        }
        self.actions_scratch.clear();
        let mut drained = std::mem::take(&mut *actions);
        for action in drained.drain(..) {
            if is_post_layout_geom_action(&action) {
                self.actions_scratch.push(action);
            } else {
                actions.push(action);
            }
        }
        if actions.is_empty() {
            *actions = drained;
        }
        drop(actions);

        if self.actions_scratch.is_empty() {
            return false;
        }
        let mut subpanel_body_changed = false;
        let geom_actions = std::mem::take(&mut self.actions_scratch);
        for action in geom_actions {
            match action {
                ViewAction::SubpanelBodyResized(w, h) => {
                    if self.apply_subpanel_body_resize(w, h, tab, ctx) {
                        subpanel_body_changed = true;
                    }
                }
                ViewAction::PlotResized(surface) => {
                    self.dirty
                        .insert(DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface));
                }
                ViewAction::DepthPlotResized => {
                    self.dirty.insert(DirtyFlags::DEPTH);
                }
                ViewAction::ScannerListResized => {
                    self.dirty.insert(DirtyFlags::SCANNER);
                }
                ViewAction::OutcomesListResized => {
                    self.dirty.insert(DirtyFlags::OUTCOMES);
                }
                ViewAction::TradesListResized => {
                    self.dirty.insert(DirtyFlags::TRADES);
                }
                ViewAction::BookListResized => {
                    self.handle_book_list_resized(tab, ctx);
                }
                _ => {}
            }
        }
        subpanel_body_changed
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
                    if (w.is_finite() && w > 0.0 && (w - self.body_width).abs() > 0.5)
                        || (h.is_finite() && h > 0.0 && (h - self.body_height).abs() > 0.5)
                    {
                        let prev_tier = BreakpointTier::from_width(self.body_width);
                        if w.is_finite() && w > 0.0 {
                            self.body_width = w.max(1.0);
                        }
                        if h.is_finite() && h > 0.0 {
                            self.body_height = h.max(1.0);
                        }
                        let next_tier = BreakpointTier::from_width(self.body_width);
                        let compact_h = self.body_height.is_finite()
                            && self.body_height > 0.0
                            && self.body_height < 260.0;
                        if let Some(ch) = &mut self.chart {
                            ch.set_compact_legend(ctx.ui.window, &ctx.ui.theme, compact_h);
                        }
                        if let Some(sub) = &mut self.subpanel {
                            sub.sync_modal_viewport(ctx.ui.window);
                        }
                        self.dirty.insert(
                            DirtyFlags::TOOLBAR
                                | DirtyFlags::SUMMARY
                                | DirtyFlags::SCANNER
                                | DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::OUTCOMES
                                | DirtyFlags::BOOK
                                | DirtyFlags::TRADES,
                        );
                        if next_tier != prev_tier {
                            self.dirty.insert(
                                DirtyFlags::MAIN_BASE_CHART
                                    | DirtyFlags::DETAIL_BASE_CHART
                                    | DirtyFlags::DEPTH
                                    | DirtyFlags::RULES,
                            );
                        }
                    }
                }
                ViewAction::SubpanelBodyResized(w, h) => {
                    let _ = self.apply_subpanel_body_resize(w, h, tab, ctx);
                }
                ViewAction::PlotResized(surface) => {
                    self.dirty
                        .insert(DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface));
                }
                ViewAction::DepthPlotResized => {
                    self.dirty.insert(DirtyFlags::DEPTH);
                }
                ViewAction::ScannerListResized => {
                    self.dirty.insert(DirtyFlags::SCANNER);
                }
                ViewAction::OutcomesListResized => {
                    self.dirty.insert(DirtyFlags::OUTCOMES);
                }
                ViewAction::TradesListResized => {
                    self.dirty.insert(DirtyFlags::TRADES);
                }
                ViewAction::BookListResized => {
                    self.handle_book_list_resized(tab, ctx);
                }
                ViewAction::SwitchToScanner => {
                    if tab.config.mode != WidgetMode::Scanner {
                        tab.config.mode = WidgetMode::Scanner;
                        self.chrome.close_popovers(ctx.ui.window);
                        self.pending_post_layout_sync = false;
                        self.detail_modal_requested = false;
                        if let Some(sub) = &mut self.subpanel {
                            sub.cancel_active_drags(ctx.ui.window);
                            sub.close_detail_modal(ctx.ui.window);
                        }
                        self.detail_host_mode = DetailHostMode::Hidden;
                        self.service.stop_monitor_streams();
                        self.book_loading = false;
                        self.trades_loading = false;
                        self.cancel_translation_state();
                        self.clear_hover_state(ChartSurfaceId::Main, ctx);
                        self.clear_hover_state(ChartSurfaceId::Detail, ctx);
                        self.ensure_mode_views(WidgetMode::Scanner, &tab.config, ctx);
                        if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                            let launched = self.service.fetch_scanner_venues(
                                &src,
                                &ctx.host.venue_states,
                                &tab.config.scanner,
                            );
                            self.mark_scanner_venues_loading(launched, false);
                        }
                        if !self.scanner.entries().is_empty() {
                            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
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
                        self.scanner_manual_refreshing = false;
                        self.cancel_translation_state();
                        self.ensure_mode_views(WidgetMode::Monitor, &tab.config, ctx);
                        self.start_monitor_fetches(tab, ctx, false);
                        self.dirty.insert(DirtyFlags::ALL);
                        self.tabs_dirty = true;
                        ctx.mark_config_dirty();
                    }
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
                        if tab.config.scanner.ai_translate_enabled {
                            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                        }
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerSelectCategory(cat) => {
                    if tab.config.scanner.category != cat {
                        tab.config.scanner.category = cat;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
                        if tab.config.scanner.ai_translate_enabled {
                            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                        }
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerSearchChanged(q) => {
                    if tab.config.scanner.search != q {
                        tab.config.scanner.search = q;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::SCANNER);
                        if tab.config.scanner.ai_translate_enabled {
                            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                        }
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerSelectSort(sort) => {
                    if tab.config.scanner.sort != sort {
                        tab.config.scanner.sort = sort;
                        self.scanner
                            .apply_filter_and_sort(&tab.config.scanner, now_ms);
                        self.dirty.insert(DirtyFlags::TOOLBAR | DirtyFlags::SCANNER);
                        if tab.config.scanner.ai_translate_enabled {
                            self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                        }
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ScannerRefresh => {
                    if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                        let launched = self.service.fetch_scanner_venues(
                            &src,
                            &ctx.host.venue_states,
                            &tab.config.scanner,
                        );
                        self.mark_scanner_venues_loading(launched, true);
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
                ViewAction::ScannerOverflowDismissed(pid) => {
                    self.chrome.on_scanner_overflow_dismissed(pid);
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
                            self.scanner_manual_refreshing = false;
                            self.cancel_translation_state();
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
                        self.service.cancel_main_series_except(Some(range));
                        self.service.cancel_detail_series_except(Some(range));
                        self.main_chart.viewport.clear();
                        self.detail_chart.viewport.clear();
                        self.main_chart.series_error = None;
                        self.detail_chart.series_error = None;
                        self.main_chart.series_loading = false;
                        self.main_chart.loading_range = None;
                        self.detail_chart.series_loading = false;
                        self.detail_chart.loading_range = None;
                        self.clear_hover_state(ChartSurfaceId::Main, ctx);
                        self.clear_hover_state(ChartSurfaceId::Detail, ctx);
                        if let Some(event) = Self::resolve_target_event(tab)
                            && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
                        {
                            self.maybe_fetch_missing_main_series(&src, &event, &tab.config, false);
                            self.maybe_fetch_missing_detail_series(
                                &src,
                                &event,
                                &tab.config,
                                false,
                            );
                        }
                        self.dirty.insert(
                            DirtyFlags::TOOLBAR
                                | DirtyFlags::MAIN_BASE_CHART
                                | DirtyFlags::MAIN_LEGEND
                                | DirtyFlags::DETAIL_BASE_CHART
                                | DirtyFlags::DETAIL_LEGEND
                                | DirtyFlags::STREAMS
                                | DirtyFlags::POPOVER_SYNC,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SelectChartMode(mode) => {
                    if tab.config.chart_mode != mode {
                        tab.config.chart_mode = mode;
                        self.clear_hover_state(ChartSurfaceId::Main, ctx);
                        self.dirty.insert(
                            DirtyFlags::TOOLBAR
                                | DirtyFlags::MAIN_BASE_CHART
                                | DirtyFlags::POPOVER_SYNC,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::ToggleChartOptionsPopover => {
                    let avail = self.chart_options_availability(&tab.config);
                    self.chrome.toggle_chart_options_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        &tab.config,
                        avail,
                    );
                }
                ViewAction::OptionsPopoverDismissed(pid) => {
                    self.chrome.on_options_popover_dismissed(pid);
                }
                ViewAction::SelectChartScale(scale) => {
                    tab.config.chart_scale = scale;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_HOVER_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::DETAIL_HOVER_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::SelectOddsUnit(unit) => {
                    tab.config.odds_unit = unit;
                    self.dirty.insert(
                        DirtyFlags::SUMMARY
                            | DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_LEGEND
                            | DirtyFlags::MAIN_HOVER_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::DETAIL_LEGEND
                            | DirtyFlags::DETAIL_HOVER_CHART
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::BOOK
                            | DirtyFlags::DEPTH
                            | DirtyFlags::TRADES
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::SelectCurveStyle(style) => {
                    tab.config.curve_style = style;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_HOVER_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::DETAIL_HOVER_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleCandles => {
                    tab.config.show_candles = !tab.config.show_candles;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleVolume => {
                    tab.config.show_volume = !tab.config.show_volume;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleArea => {
                    tab.config.show_area = !tab.config.show_area;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleMidline50 => {
                    tab.config.show_midline_50 = !tab.config.show_midline_50;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleBidAskGuides => {
                    tab.config.show_bid_ask_guides = !tab.config.show_bid_ask_guides;
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::STREAMS
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleFutureDimming => {
                    tab.config.show_future_dimming = !tab.config.show_future_dimming;
                    self.dirty.insert(
                        DirtyFlags::MAIN_HOVER_CHART
                            | DirtyFlags::DETAIL_HOVER_CHART
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleVigNormalize => {
                    tab.config.vig_normalized = !tab.config.vig_normalized;
                    if let Some(detail) = &self.event_detail {
                        self.cached_dist =
                            detect_implied_distribution(&detail.markets, tab.config.vig_normalized);
                    }
                    self.dirty.insert(
                        DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_HOVER_CHART
                            | DirtyFlags::MAIN_LEGEND
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleRuler => {
                    let next = !tab.config.ruler_active;
                    tab.config.ruler_active = next;
                    if let Some(ch) = &self.chart {
                        ch.set_ruler_mode_flag(next);
                    }
                    if let Some(ch) = self
                        .subpanel
                        .as_ref()
                        .and_then(SubPanelContainer::detail_chart)
                    {
                        ch.set_ruler_mode_flag(next);
                    }
                    if !next {
                        self.clear_ruler_state(ChartSurfaceId::Main, ctx);
                        self.clear_ruler_state(ChartSurfaceId::Detail, ctx);
                    }
                    self.dirty.insert(DirtyFlags::POPOVER_SYNC);
                    ctx.mark_config_dirty();
                }
                ViewAction::ResetZoom(target) => match target {
                    Some(surface) => {
                        self.chart_state_mut(surface).viewport.reset();
                        self.dirty.insert(
                            DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface),
                        );
                    }
                    None => {
                        self.main_chart.viewport.reset();
                        self.detail_chart.viewport.reset();
                        self.dirty.insert(
                            DirtyFlags::MAIN_BASE_CHART
                                | DirtyFlags::MAIN_HOVER_CHART
                                | DirtyFlags::DETAIL_BASE_CHART
                                | DirtyFlags::DETAIL_HOVER_CHART,
                        );
                    }
                },
                ViewAction::ToggleAiTranslate => {
                    let next_enabled = match tab.config.mode {
                        WidgetMode::Scanner => {
                            tab.config.scanner.ai_translate_enabled =
                                !tab.config.scanner.ai_translate_enabled;
                            tab.config.scanner.ai_translate_enabled
                        }
                        WidgetMode::Monitor => {
                            tab.config.ai_translate_enabled = !tab.config.ai_translate_enabled;
                            tab.config.ai_translate_enabled
                        }
                    };
                    if next_enabled {
                        self.trigger_translation_if_enabled(&mut tab.config, ctx, true);
                    } else {
                        self.cancel_translation_state();
                    }
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR
                            | DirtyFlags::SCANNER
                            | DirtyFlags::SUMMARY
                            | DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::MAIN_LEGEND
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::DETAIL_LEGEND
                            | DirtyFlags::SUBPANEL_LAYOUT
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
                    if !tab.config.subpanel_open {
                        self.detail_modal_requested = false;
                    } else {
                        self.maybe_auto_open_binary_detail(tab, ctx);
                        self.dirty.insert(
                            DirtyFlags::OUTCOMES
                                | DirtyFlags::RULES
                                | DirtyFlags::DETAIL_BASE_CHART
                                | DirtyFlags::BOOK
                                | DirtyFlags::DEPTH
                                | DirtyFlags::TRADES,
                        );
                    }
                    self.dirty.insert(
                        DirtyFlags::TOOLBAR
                            | DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::STREAMS
                            | DirtyFlags::POPOVER_SYNC,
                    );
                    ctx.mark_config_dirty();
                }
                ViewAction::ToggleDetailInlineDock => {
                    if can_toggle_detail_inline_dock(self.subpanel_body_w, self.subpanel_body_h) {
                        let next_pref = match self.detail_host_mode {
                            DetailHostMode::DockRight => DetailInlineDock::Bottom,
                            DetailHostMode::DockBottom => DetailInlineDock::Right,
                            DetailHostMode::Hidden | DetailHostMode::Modal => {
                                match self.detail_inline_prefs.dock_pref {
                                    Some(DetailInlineDock::Bottom) => DetailInlineDock::Right,
                                    None | Some(DetailInlineDock::Right) => {
                                        DetailInlineDock::Bottom
                                    }
                                }
                            }
                        };
                        self.detail_inline_prefs.dock_pref = Some(next_pref);
                        self.dirty.insert(DirtyFlags::SUBPANEL_LAYOUT);
                    }
                }
                ViewAction::DetailSplitterDragExtent { dock, extent_px } => {
                    let (clamped, current) = match dock {
                        DetailInlineDock::Right => {
                            let c = clamp_detail_right_width(extent_px, self.subpanel_body_w);
                            let cur = match self.detail_inline_prefs.right_width_px {
                                Some(prev) => clamp_detail_right_width(prev, self.subpanel_body_w),
                                None => {
                                    resolve_detail_inline_tier(
                                        self.subpanel_body_w,
                                        self.subpanel_body_h,
                                        DetailInlinePrefs {
                                            dock_pref: Some(DetailInlineDock::Right),
                                            ..DetailInlinePrefs::default()
                                        },
                                    )
                                    .inline_extent_px
                                }
                            };
                            (c, cur)
                        }
                        DetailInlineDock::Bottom => {
                            let c = clamp_detail_bottom_height(extent_px, self.subpanel_body_h);
                            let cur = match self.detail_inline_prefs.bottom_height_px {
                                Some(prev) => {
                                    clamp_detail_bottom_height(prev, self.subpanel_body_h)
                                }
                                None => {
                                    resolve_detail_inline_tier(
                                        self.subpanel_body_w,
                                        self.subpanel_body_h,
                                        DetailInlinePrefs {
                                            dock_pref: Some(DetailInlineDock::Bottom),
                                            ..DetailInlinePrefs::default()
                                        },
                                    )
                                    .inline_extent_px
                                }
                            };
                            (c, cur)
                        }
                    };
                    if clamped.is_finite() && (clamped - current).abs() > 0.5 {
                        match dock {
                            DetailInlineDock::Right => {
                                self.detail_inline_prefs.right_width_px = Some(clamped);
                            }
                            DetailInlineDock::Bottom => {
                                self.detail_inline_prefs.bottom_height_px = Some(clamped);
                            }
                        }
                        self.dirty.insert(DirtyFlags::SUBPANEL_LAYOUT);
                    }
                }
                ViewAction::ChartHoverMove { surface, x, y } => {
                    let next_ts = self.peek_snapped_ts(surface, x, tab.config.range);
                    let st = self.chart_state_mut(surface);
                    st.hover_local = Some((x, y));
                    if st.hover_active
                        && next_ts.is_some()
                        && next_ts == st.last_hover_snapped_ts
                        && st.ruler_anchor.is_none()
                    {
                        self.dirty.insert(DirtyFlags::hover_cursor_y(surface));
                    } else {
                        self.dirty.insert(DirtyFlags::hover_chart(surface));
                    }
                }
                ViewAction::ChartHoverLeave(surface) => {
                    self.clear_hover_state(surface, ctx);
                }
                ViewAction::ChartWheelZoom {
                    surface,
                    norm_x,
                    delta_y,
                } => {
                    if self
                        .chart_state_mut(surface)
                        .viewport
                        .zoom_wheel(norm_x, delta_y)
                    {
                        self.dirty.insert(
                            DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface),
                        );
                    }
                }
                ViewAction::ChartDragPan { surface, dx_px } => {
                    let fallback_w = self.body_width;
                    let st = self.chart_state_mut(surface);
                    let plot_w = st
                        .cached_base_scene
                        .as_ref()
                        .map_or(fallback_w, |s| s.plot.width);
                    if st.viewport.drag_pan(dx_px, plot_w) {
                        self.dirty.insert(
                            DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface),
                        );
                    }
                }
                ViewAction::ChartXAxisStretchStart(surface) => {
                    let st = self.chart_state_mut(surface);
                    st.xaxis_stretch_bounds = Some((st.viewport.x_min_ms, st.viewport.x_max_ms));
                }
                ViewAction::ChartXAxisStretchMove {
                    surface,
                    total_dx_px,
                    norm_x,
                } => {
                    let st = self.chart_state_mut(surface);
                    if let Some((init_min, init_max)) = st.xaxis_stretch_bounds
                        && st
                            .viewport
                            .stretch_x_axis(init_min, init_max, total_dx_px, norm_x)
                    {
                        self.dirty.insert(
                            DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface),
                        );
                    }
                }
                ViewAction::ChartXAxisStretchEnd(surface) => {
                    self.chart_state_mut(surface).xaxis_stretch_bounds = None;
                }
                ViewAction::ChartRulerStart { surface, x, y } => {
                    let prob_scale = match surface {
                        ChartSurfaceId::Main => self.vig_scale_factor(&tab.config),
                        ChartSurfaceId::Detail => 1.0,
                    };
                    if let Some(anchor) =
                        self.compute_ruler_anchor(surface, x, y, tab.config.range, prob_scale)
                    {
                        let eval = self.compute_ruler_eval(
                            surface,
                            anchor,
                            x,
                            y,
                            tab.config.range,
                            prob_scale,
                        );
                        let st = self.chart_state_mut(surface);
                        st.ruler_anchor = Some(anchor);
                        st.ruler_eval = eval;
                        self.dirty.insert(DirtyFlags::ruler_only(surface));
                    }
                }
                ViewAction::ChartRulerUpdate { surface, x, y } => {
                    if let Some(anchor) = self.chart_state(surface).ruler_anchor {
                        let prob_scale = match surface {
                            ChartSurfaceId::Main => self.vig_scale_factor(&tab.config),
                            ChartSurfaceId::Detail => 1.0,
                        };
                        let eval = self.compute_ruler_eval(
                            surface,
                            anchor,
                            x,
                            y,
                            tab.config.range,
                            prob_scale,
                        );
                        self.chart_state_mut(surface).ruler_eval = eval;
                        self.dirty.insert(DirtyFlags::ruler_only(surface));
                    }
                }
                ViewAction::ChartRulerFinish(surface) => {
                    if self.chart_state(surface).ruler_eval.is_some() {
                        self.dirty.insert(DirtyFlags::ruler_only(surface));
                    }
                }
                ViewAction::ChartEscape(surface) => {
                    tab.config.ruler_active = false;
                    self.clear_ruler_state(surface, ctx);
                    if let Some(ch) = &self.chart {
                        ch.set_ruler_mode_flag(false);
                    }
                    if let Some(ch) = self
                        .subpanel
                        .as_ref()
                        .and_then(SubPanelContainer::detail_chart)
                    {
                        ch.set_ruler_mode_flag(false);
                    }
                    self.dirty.insert(DirtyFlags::POPOVER_SYNC);
                    ctx.mark_config_dirty();
                }
                ViewAction::ChartBackToLatest(surface) => {
                    if self.chart_state_mut(surface).viewport.back_to_latest() {
                        self.dirty.insert(
                            DirtyFlags::base_chart(surface) | DirtyFlags::hover_chart(surface),
                        );
                    }
                }
                ViewAction::LegendHover { surface, leg } => {
                    let st = self.chart_state_mut(surface);
                    if st.hovered_legend_leg != leg {
                        st.hovered_legend_leg = leg;
                        self.dirty
                            .insert(DirtyFlags::base_chart(surface) | DirtyFlags::legend(surface));
                    }
                }
                ViewAction::LegendToggle { surface, leg } => {
                    let legs_count = self
                        .legs_for_surface(surface)
                        .iter()
                        .filter(|l| !self.chart_state(surface).hidden_legs.contains(*l))
                        .count();
                    let st = self.chart_state_mut(surface);
                    if st.hidden_legs.contains(&leg) {
                        st.hidden_legs.remove(&leg);
                    } else if legs_count > 1 {
                        st.hidden_legs.insert(leg);
                    }
                    self.dirty.insert(
                        DirtyFlags::base_chart(surface)
                            | DirtyFlags::legend(surface)
                            | DirtyFlags::POPOVER_SYNC,
                    );
                }
                ViewAction::LegendSolo { surface, leg } => {
                    let vis: Vec<PredictionLegRef> = self.legs_for_surface(surface).to_vec();
                    let st = self.chart_state_mut(surface);
                    let already_solo = vis
                        .iter()
                        .all(|l| (l == &leg) != st.hidden_legs.contains(l));
                    st.hidden_legs.clear();
                    if !already_solo {
                        for other in vis {
                            if other != leg {
                                st.hidden_legs.insert(other);
                            }
                        }
                    }
                    self.dirty.insert(
                        DirtyFlags::base_chart(surface)
                            | DirtyFlags::legend(surface)
                            | DirtyFlags::POPOVER_SYNC,
                    );
                }
                ViewAction::ChartRetry(surface) => match surface {
                    ChartSurfaceId::Main => {
                        if let Some(event) = Self::resolve_target_event(tab)
                            && self.event_detail.as_ref().is_some_and(|d| d.event == event)
                            && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
                        {
                            if tab.config.chart_mode == ChartMode::Distribution
                                && self.cached_dist.is_none()
                            {
                                self.start_monitor_fetches(tab, ctx, true);
                            } else {
                                self.maybe_fetch_missing_main_series(
                                    &src,
                                    &event,
                                    &tab.config,
                                    true,
                                );
                                self.dirty.insert(DirtyFlags::MAIN_BASE_CHART);
                            }
                        } else {
                            self.start_monitor_fetches(tab, ctx, true);
                        }
                    }
                    ChartSurfaceId::Detail => {
                        if let Some(event) = Self::resolve_target_event(tab)
                            && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
                        {
                            self.maybe_fetch_missing_detail_series(&src, &event, &tab.config, true);
                            self.dirty.insert(DirtyFlags::DETAIL_BASE_CHART);
                        }
                    }
                },
                ViewAction::SelectNarrowTab(nt) => {
                    self.narrow_tab = nt;
                    if let Some(prim) = nt.to_primary() {
                        tab.config.primary_tab = prim;
                    }
                    if nt != NarrowTab::Outcomes {
                        self.detail_modal_requested = false;
                    } else {
                        self.maybe_auto_open_binary_detail(tab, ctx);
                    }
                    self.dirty.insert(
                        DirtyFlags::SUBPANEL_LAYOUT
                            | DirtyFlags::MAIN_BASE_CHART
                            | DirtyFlags::DETAIL_BASE_CHART
                            | DirtyFlags::OUTCOMES
                            | DirtyFlags::BOOK
                            | DirtyFlags::DEPTH
                            | DirtyFlags::TRADES
                            | DirtyFlags::RULES
                            | DirtyFlags::STREAMS
                            | DirtyFlags::POPOVER_SYNC,
                    );
                }
                ViewAction::SelectPrimaryTab(prim) => {
                    if tab.config.primary_tab != prim {
                        tab.config.primary_tab = prim;
                        if prim != PrimarySubpanelTab::Outcomes {
                            self.detail_modal_requested = false;
                        } else {
                            self.maybe_auto_open_binary_detail(tab, ctx);
                        }
                        self.dirty.insert(
                            DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::OUTCOMES
                                | DirtyFlags::DETAIL_BASE_CHART
                                | DirtyFlags::BOOK
                                | DirtyFlags::DEPTH
                                | DirtyFlags::TRADES
                                | DirtyFlags::RULES
                                | DirtyFlags::STREAMS
                                | DirtyFlags::POPOVER_SYNC,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SelectDetailTab(dtab) => {
                    if tab.config.detail_tab != dtab {
                        tab.config.detail_tab = dtab;
                        self.dirty.insert(
                            DirtyFlags::SUBPANEL_LAYOUT
                                | DirtyFlags::DETAIL_BASE_CHART
                                | DirtyFlags::DETAIL_LEGEND
                                | DirtyFlags::BOOK
                                | DirtyFlags::DEPTH
                                | DirtyFlags::TRADES
                                | DirtyFlags::STREAMS
                                | DirtyFlags::POPOVER_SYNC,
                        );
                        ctx.mark_config_dirty();
                    }
                }
                ViewAction::SelectDetailLeg(leg_id) => {
                    if tab.config.detail_leg_id.as_deref() != Some(leg_id.as_str()) {
                        tab.config.detail_leg_id = Some(leg_id);
                        self.reset_detail_book_trades();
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
                ViewAction::OpenDetailMarket(market_id) => {
                    self.open_detail_market(tab, market_id, true, ctx);
                }
                ViewAction::CloseDetailPanel => {
                    self.close_detail_panel(tab, ctx);
                }
                ViewAction::DetailModalDismissed(pid) => {
                    if self
                        .subpanel
                        .as_ref()
                        .and_then(SubPanelContainer::detail_modal_id)
                        == Some(pid)
                    {
                        self.close_detail_panel(tab, ctx);
                    }
                }
                ViewAction::SplitterDragRatio(ratio) => {
                    let clamped = PredictionMarketTabConfig::clamp_split_ratio(ratio);
                    if (tab.config.split_ratio - clamped).abs() > 0.002 {
                        tab.config.split_ratio = clamped;
                        self.dirty.insert(DirtyFlags::SUBPANEL_LAYOUT);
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
                            self.resync_main_series_legs(tab, ctx);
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
                        let win_rows = self
                            .active_book_window_rows(ctx.ui.window)
                            .max(self.last_book_window_rows);
                        self.last_book_window_rows = win_rows;
                        let fallback = self.stream_leg_fallback_prob(&tab.config);
                        self.book
                            .group_into(norm, win_rows, fallback, &mut self.book_snapshot);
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
                    self.book_overlay = BookOverlayState::Loading;
                    self.book_loading = true;
                    self.service.stop_book_subscription();
                    self.dirty
                        .insert(DirtyFlags::STREAMS | DirtyFlags::BOOK | DirtyFlags::DEPTH);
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
                ViewAction::TradesRetry => {
                    self.trades_error = None;
                    self.trades_loading = true;
                    self.service.stop_trades_subscription();
                    self.dirty.insert(DirtyFlags::STREAMS | DirtyFlags::TRADES);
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
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if tab.config.mode == WidgetMode::Scanner {
            if let Some(sv) = &self.scanner_view
                && sv.rect_changed(ctx.ui.window)
            {
                self.dirty.insert(DirtyFlags::SCANNER);
            }
            return;
        }
        if let Some(ch) = &self.chart
            && ch.rect_changed(ctx.ui.window)
        {
            self.dirty.insert(DirtyFlags::MAIN_BASE_CHART);
        }
        if let Some(sub) = &self.subpanel {
            let bh_rect = ctx.ui.window.node_screen_rect(sub.bodies_host());
            let nw = if bh_rect.size.width.0.is_finite() && bh_rect.size.width.0 > 0.0 {
                bh_rect.size.width.0
            } else {
                0.0
            };
            let nh = if bh_rect.size.height.0.is_finite() && bh_rect.size.height.0 > 0.0 {
                bh_rect.size.height.0
            } else {
                0.0
            };
            if (nw - self.subpanel_body_w).abs() > 0.5 || (nh - self.subpanel_body_h).abs() > 0.5 {
                self.subpanel_body_w = nw;
                self.subpanel_body_h = nh;
                self.maybe_auto_open_binary_detail(tab, ctx);
                self.dirty.insert(
                    DirtyFlags::SUBPANEL_LAYOUT
                        | DirtyFlags::OUTCOMES
                        | DirtyFlags::STREAMS
                        | DirtyFlags::POPOVER_SYNC,
                );
            }
        }

        let tier = BreakpointTier::from_width(self.body_width);
        let inspector_visible = match tier {
            BreakpointTier::Narrow => self.narrow_tab != NarrowTab::Trend,
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_open,
        };
        if !inspector_visible {
            return;
        }
        let active_prim = match tier {
            BreakpointTier::Narrow => self
                .narrow_tab
                .to_primary()
                .unwrap_or(tab.config.primary_tab),
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.primary_tab,
        };
        if let Some(sub) = &self.subpanel
            && active_prim == PrimarySubpanelTab::Outcomes
        {
            if sub
                .outcomes()
                .is_some_and(|v| v.rect_changed(ctx.ui.window))
            {
                self.dirty.insert(DirtyFlags::OUTCOMES);
            }
            if self.detail_host_mode != DetailHostMode::Hidden {
                match tab.config.detail_tab {
                    DetailTab::YesNoChart => {
                        if sub
                            .detail_chart()
                            .is_some_and(|c| c.rect_changed(ctx.ui.window))
                        {
                            self.dirty.insert(DirtyFlags::DETAIL_BASE_CHART);
                        }
                    }
                    DetailTab::Book => {
                        if sub.book().is_some_and(|v| v.rect_changed(ctx.ui.window)) {
                            self.dirty.insert(DirtyFlags::BOOK);
                        }
                    }
                    DetailTab::Depth => {
                        if sub.depth().is_some_and(|v| v.rect_changed(ctx.ui.window)) {
                            self.dirty.insert(DirtyFlags::DEPTH);
                        }
                    }
                    DetailTab::Trades => {
                        if sub.trades().is_some_and(|v| v.rect_changed(ctx.ui.window)) {
                            self.dirty.insert(DirtyFlags::TRADES);
                        }
                    }
                }
            }
        }
    }

    fn flush_subpanel_layout_only(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.dirty.remove(DirtyFlags::SUBPANEL_LAYOUT);
        let tier = BreakpointTier::from_width(self.body_width);
        let outcomes_visible = self.is_outcomes_visible(&tab.config, tier);
        if !outcomes_visible && self.detail_modal_requested {
            self.detail_modal_requested = false;
        }
        let detail_mkt = self.detail_market(&tab.config).cloned();
        let translated_mkt = detail_mkt.as_ref().and_then(|m| {
            if tab.config.ai_translate_enabled {
                let key = format_smolstr!("mkt:{}", m.market.market_id);
                self.translations
                    .get(ctx.host.language.current(), key.as_str())
                    .map(str::to_owned)
            } else {
                None
            }
        });
        let next_detail_layout = resolve_detail_host_mode(
            outcomes_visible,
            detail_mkt.is_some(),
            self.detail_modal_requested,
            self.subpanel_body_w,
            self.subpanel_body_h,
            self.detail_inline_prefs,
        );
        let can_toggle_detail_dock =
            can_toggle_detail_inline_dock(self.subpanel_body_w, self.subpanel_body_h);
        let prev_mode = self.detail_host_mode;
        if prev_mode == DetailHostMode::Modal
            && matches!(
                next_detail_layout.mode,
                DetailHostMode::DockRight | DetailHostMode::DockBottom
            )
        {
            self.detail_modal_requested = false;
        }
        self.detail_host_mode = next_detail_layout.mode;

        if prev_mode != next_detail_layout.mode {
            if next_detail_layout.mode == DetailHostMode::Hidden {
                self.detail_chart.hover_local = None;
                self.detail_chart.last_hover_snapped_ts = None;
                self.detail_chart.hover_active = false;
                self.dirty
                    .insert(DirtyFlags::OUTCOMES | DirtyFlags::STREAMS | DirtyFlags::POPOVER_SYNC);
            } else if prev_mode == DetailHostMode::Hidden
                || prev_mode == DetailHostMode::Modal
                || next_detail_layout.mode == DetailHostMode::Modal
            {
                self.dirty.insert(
                    DirtyFlags::DETAIL_BASE_CHART
                        | DirtyFlags::DETAIL_LEGEND
                        | DirtyFlags::BOOK
                        | DirtyFlags::DEPTH
                        | DirtyFlags::TRADES
                        | DirtyFlags::OUTCOMES
                        | DirtyFlags::STREAMS
                        | DirtyFlags::POPOVER_SYNC,
                );
            }
        }

        let target_prim = match tier {
            BreakpointTier::Narrow => self
                .narrow_tab
                .to_primary()
                .unwrap_or(tab.config.primary_tab),
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.primary_tab,
        };
        let inspector_visible = match tier {
            BreakpointTier::Narrow => self.narrow_tab != NarrowTab::Trend,
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_open,
        };
        let mut layout_changed = false;
        if let Some(sub) = &mut self.subpanel {
            layout_changed |= sub.sync_layout(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                tier,
                &tab.config,
                self.narrow_tab,
            );
            if inspector_visible {
                sub.ensure_primary_mounted(&mut ctx.ui, &ctx.host.language, target_prim);
            }
            layout_changed |= sub.sync_detail_host(
                &mut ctx.ui,
                &ctx.host.language,
                &tab.config,
                next_detail_layout,
                can_toggle_detail_dock,
                detail_mkt.as_ref(),
                translated_mkt.as_deref(),
            );
            if outcomes_visible
                && self.subpanel_body_w.is_finite()
                && self.subpanel_body_w > 1.0
                && let Some(ov) = sub.outcomes_mut()
            {
                let predicted_w = match next_detail_layout.mode {
                    DetailHostMode::DockRight => (self.subpanel_body_w
                        - next_detail_layout.inline_extent_px.round()
                        - crate::viewport::DETAIL_SPLITTER_FLOW_PX)
                        .max(0.0),
                    DetailHostMode::DockBottom | DetailHostMode::Hidden | DetailHostMode::Modal => {
                        self.subpanel_body_w
                    }
                };
                ov.sync_columns_for_width(ctx.ui.window, predicted_w);
            }
        }
        layout_changed && ctx.ui.window.is_layout_dirty()
    }

    fn flush_main_chart_dirty(
        &mut self,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        utc_offset: time::UtcOffset,
    ) {
        if self.dirty.contains(DirtyFlags::MAIN_BASE_CHART) {
            let sync_legend = self.dirty.contains(DirtyFlags::MAIN_LEGEND);
            self.dirty.remove(DirtyFlags::MAIN_BASE_CHART);
            self.dirty.remove(DirtyFlags::MAIN_LEGEND);
            self.sync_base_chart(ChartSurfaceId::Main, config, ctx, utc_offset, sync_legend);
        } else if self.dirty.contains(DirtyFlags::MAIN_LEGEND) {
            self.dirty.remove(DirtyFlags::MAIN_LEGEND);
            self.sync_legend_only(ChartSurfaceId::Main, config, ctx);
        }
        self.flush_chart_hover_dirty(ChartSurfaceId::Main, config, ctx, utc_offset);
    }

    fn flush_dirty(
        &mut self,
        tab: &mut InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &mut WidgetContext<'_>,
        allow_defer: bool,
    ) {
        if !tab.has_content {
            let theme = ctx.ui.theme.clone();
            self.suspend_all_inner_loading(ctx.ui.window, &theme);
            self.pending_post_layout_sync = false;
            self.dirty = DirtyFlags::NONE;
            return;
        }
        if self.dirty.is_empty() {
            return;
        }
        let now_ms = self.clock.now_ms();
        let utc_offset = ctx.host.current_time_zone(ctx.reactive);
        let tier = BreakpointTier::from_width(self.body_width);
        self.ensure_mode_views(tab.config.mode, &tab.config, ctx);

        if self.dirty.contains(DirtyFlags::TOOLBAR) {
            self.dirty.remove(DirtyFlags::TOOLBAR);
            let has_selection = Self::resolve_target_event(tab).is_some();
            let scanner_refreshing =
                self.scanner_manual_refreshing && self.scanner.visible_len() > 0;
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
                scanner_refreshing,
            );
        }

        if tab.config.mode == WidgetMode::Scanner {
            if self.dirty.contains(DirtyFlags::STREAMS) {
                self.dirty.remove(DirtyFlags::STREAMS);
                self.sync_streams_for_monitor(tab, ctx);
            }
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

        if self.dirty.contains(DirtyFlags::SUBPANEL_LAYOUT) {
            let layout_mutated = self.flush_subpanel_layout_only(tab, ctx);
            if allow_defer && layout_mutated {
                self.pending_post_layout_sync = true;
                ctx.ui.window.request_post_layout_sync();
            }
        }

        if self.dirty.contains(DirtyFlags::STREAMS) {
            self.dirty.remove(DirtyFlags::STREAMS);
            self.sync_streams_for_monitor(tab, ctx);
        }

        if self.dirty.contains(DirtyFlags::SUMMARY) {
            self.dirty.remove(DirtyFlags::SUMMARY);
            let compact_h =
                self.body_height.is_finite() && self.body_height > 0.0 && self.body_height < 260.0;
            if let Some(ch) = &mut self.chart {
                ch.set_compact_legend(ctx.ui.window, &ctx.ui.theme, compact_h);
            }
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

        let defer_geom = allow_defer && self.pending_post_layout_sync;
        let main_chart_visible =
            tier != BreakpointTier::Narrow || self.narrow_tab == NarrowTab::Trend;
        if !main_chart_visible {
            if let Some(ch) = &mut self.chart {
                ch.suspend_loading(ctx.ui.window);
            }
        } else if !defer_geom {
            self.flush_main_chart_dirty(&tab.config, ctx, utc_offset);
        } else if !self.dirty.contains(DirtyFlags::MAIN_BASE_CHART) {
            if self.dirty.contains(DirtyFlags::MAIN_LEGEND) {
                self.dirty.remove(DirtyFlags::MAIN_LEGEND);
                self.sync_legend_only(ChartSurfaceId::Main, &tab.config, ctx);
            }
            self.flush_chart_hover_dirty(ChartSurfaceId::Main, &tab.config, ctx, utc_offset);
        }

        let inspector_visible = match tier {
            BreakpointTier::Narrow => self.narrow_tab != NarrowTab::Trend,
            BreakpointTier::Medium | BreakpointTier::Wide => tab.config.subpanel_open,
        };
        if !inspector_visible {
            if let Some(sub) = &mut self.subpanel {
                sub.suspend_all_loading(ctx.ui.window);
            }
        } else {
            let active_prim = match tier {
                BreakpointTier::Narrow => self
                    .narrow_tab
                    .to_primary()
                    .unwrap_or(tab.config.primary_tab),
                BreakpointTier::Medium | BreakpointTier::Wide => tab.config.primary_tab,
            };
            if let Some(sub) = &mut self.subpanel {
                sub.ensure_primary_mounted(&mut ctx.ui, &ctx.host.language, active_prim);
            }
            match active_prim {
                PrimarySubpanelTab::Outcomes => {
                    if let Some(sub) = &mut self.subpanel
                        && let Some(rv) = sub.rules_mut()
                    {
                        rv.suspend_loading(ctx.ui.window);
                    }
                    if !defer_geom && self.dirty.contains(DirtyFlags::OUTCOMES) {
                        self.dirty.remove(DirtyFlags::OUTCOMES);
                        let selected_mid = (self.detail_host_mode != DetailHostMode::Hidden)
                            .then_some(tab.config.detail_market_id.as_deref())
                            .flatten();
                        if let Some(sub) = &mut self.subpanel
                            && let Some(ov) = sub.outcomes_mut()
                        {
                            if self.event_detail.is_none() {
                                let defensive_ov = if self.event_detail_loading {
                                    OutcomesOverlayState::Loading
                                } else if let Some(err) = &self.event_detail_error {
                                    OutcomesOverlayState::Error(err.clone())
                                } else {
                                    OutcomesOverlayState::Empty
                                };
                                ov.set_overlay_state(&mut ctx.ui, &ctx.host.language, defensive_ov);
                            } else if !self.event_detail_loading
                                && matches!(
                                    ov.overlay_state(),
                                    Some(
                                        OutcomesOverlayState::Loading
                                            | OutcomesOverlayState::Error(_)
                                    )
                                )
                            {
                                ov.set_overlay_state(
                                    &mut ctx.ui,
                                    &ctx.host.language,
                                    OutcomesOverlayState::None,
                                );
                            }
                            ov.sync(
                                &mut ctx.ui,
                                &ctx.host.language,
                                self.event_detail.as_ref(),
                                &self.series,
                                &tab.config,
                                selected_mid,
                                &self.translations,
                                now_ms,
                            );
                        }
                    }

                    if self.detail_host_mode == DetailHostMode::Hidden {
                        if let Some(sub) = &mut self.subpanel {
                            sub.suspend_detail_loading(ctx.ui.window);
                        }
                    } else {
                        if let Some(sub) = &mut self.subpanel {
                            sub.suspend_inactive_detail_tab_loading(
                                ctx.ui.window,
                                tab.config.detail_tab,
                            );
                        }
                        if !defer_geom {
                            match tab.config.detail_tab {
                                DetailTab::YesNoChart => {
                                    if self.dirty.contains(DirtyFlags::DETAIL_BASE_CHART) {
                                        let sync_legend =
                                            self.dirty.contains(DirtyFlags::DETAIL_LEGEND);
                                        self.dirty.remove(DirtyFlags::DETAIL_BASE_CHART);
                                        self.dirty.remove(DirtyFlags::DETAIL_LEGEND);
                                        self.sync_base_chart(
                                            ChartSurfaceId::Detail,
                                            &tab.config,
                                            ctx,
                                            utc_offset,
                                            sync_legend,
                                        );
                                    } else if self.dirty.contains(DirtyFlags::DETAIL_LEGEND) {
                                        self.dirty.remove(DirtyFlags::DETAIL_LEGEND);
                                        self.sync_legend_only(
                                            ChartSurfaceId::Detail,
                                            &tab.config,
                                            ctx,
                                        );
                                    }
                                    self.flush_chart_hover_dirty(
                                        ChartSurfaceId::Detail,
                                        &tab.config,
                                        ctx,
                                        utc_offset,
                                    );
                                }
                                DetailTab::Book => {
                                    if self.dirty.contains(DirtyFlags::BOOK) {
                                        self.dirty.remove(DirtyFlags::BOOK);
                                        let needed = self.active_book_window_rows(ctx.ui.window);
                                        if needed > self.last_book_window_rows
                                            && !self.book.is_empty()
                                        {
                                            self.last_book_window_rows = needed;
                                            let fallback =
                                                self.stream_leg_fallback_prob(&tab.config);
                                            self.book.group_into(
                                                tab.config.book_grouping_mult,
                                                needed,
                                                fallback,
                                                &mut self.book_snapshot,
                                            );
                                        }
                                        let effective_overlay = self.effective_book_overlay();
                                        if let Some(sub) = &mut self.subpanel
                                            && let Some(bv) = sub.book_mut()
                                        {
                                            bv.set_overlay_state(
                                                &mut ctx.ui,
                                                &ctx.host.language,
                                                effective_overlay,
                                            );
                                            bv.sync(
                                                &mut ctx.ui,
                                                &ctx.host.language,
                                                &self.book_snapshot,
                                                &tab.config,
                                            );
                                        }
                                    }
                                }
                                DetailTab::Depth => {
                                    if self.dirty.contains(DirtyFlags::DEPTH) {
                                        self.dirty.remove(DirtyFlags::DEPTH);
                                        let effective_overlay = self.effective_book_overlay();
                                        if let Some(sub) = &mut self.subpanel
                                            && let Some(dv) = sub.depth_mut()
                                        {
                                            dv.set_overlay_state(
                                                &mut ctx.ui,
                                                &ctx.host.language,
                                                effective_overlay,
                                            );
                                            dv.sync(
                                                ctx.ui.window,
                                                &ctx.ui.theme,
                                                &self.book_snapshot,
                                                tab.config.odds_unit,
                                                &mut self.scene_scratch,
                                            );
                                        }
                                    }
                                }
                                DetailTab::Trades => {
                                    if self.dirty.contains(DirtyFlags::TRADES) {
                                        self.dirty.remove(DirtyFlags::TRADES);
                                        if let Some(sub) = &mut self.subpanel
                                            && let Some(tv) = sub.trades_mut()
                                        {
                                            tv.sync_controls(
                                                ctx.ui.window,
                                                &ctx.ui.theme,
                                                &tab.config,
                                            );
                                            tv.sync(
                                                &mut ctx.ui,
                                                &ctx.host.language,
                                                &self.trades,
                                                &tab.config,
                                                utc_offset,
                                                self.trades_loading,
                                                self.trades_error.as_deref(),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                PrimarySubpanelTab::Rules => {
                    if let Some(sub) = &mut self.subpanel {
                        if let Some(ov) = sub.outcomes_mut() {
                            ov.suspend_loading(ctx.ui.window);
                        }
                        sub.suspend_detail_loading(ctx.ui.window);
                    }
                    if self.dirty.contains(DirtyFlags::RULES) {
                        self.dirty.remove(DirtyFlags::RULES);
                        let rules_mkt = detail_market_of(self.event_detail.as_ref(), &tab.config)
                            .or_else(|| {
                                self.event_detail
                                    .as_ref()
                                    .filter(|d| d.markets.len() == 1)
                                    .map(|d| &d.markets[0])
                            });
                        if let Some(sub) = &mut self.subpanel
                            && let Some(rv) = sub.rules_mut()
                        {
                            if self.event_detail.is_none() {
                                let defensive_ov = if self.event_detail_loading {
                                    RulesOverlayState::Loading
                                } else if let Some(err) = &self.event_detail_error {
                                    RulesOverlayState::Error(err.clone())
                                } else {
                                    RulesOverlayState::Empty
                                };
                                rv.set_overlay_state(&mut ctx.ui, &ctx.host.language, defensive_ov);
                            } else if !self.event_detail_loading
                                && matches!(
                                    rv.overlay_state(),
                                    Some(RulesOverlayState::Loading | RulesOverlayState::Error(_))
                                )
                            {
                                rv.set_overlay_state(
                                    &mut ctx.ui,
                                    &ctx.host.language,
                                    RulesOverlayState::Content,
                                );
                            }
                            rv.sync(
                                &mut ctx.ui,
                                &ctx.host.language,
                                self.event_detail.as_ref(),
                                rules_mkt,
                                utc_offset,
                                tab.config.ai_translate_enabled,
                                &self.translations,
                            );
                        }
                    }
                }
            }
        }

        if self.dirty.contains(DirtyFlags::POPOVER_SYNC) {
            self.dirty.remove(DirtyFlags::POPOVER_SYNC);
            let avail = self.chart_options_availability(&tab.config);
            self.chrome.sync_open_options_popover(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &tab.config,
                avail,
            );
        }
    }

    fn flush_chart_hover_dirty(
        &mut self,
        surface: ChartSurfaceId,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        utc_offset: time::UtcOffset,
    ) {
        let hover_flag = DirtyFlags::hover_chart(surface);
        let cursor_y_flag = DirtyFlags::hover_cursor_y(surface);
        let ruler_flag = DirtyFlags::ruler_only(surface);

        if self.dirty.contains(hover_flag) {
            self.dirty.remove(hover_flag);
            self.dirty.remove(cursor_y_flag);
            self.dirty.remove(ruler_flag);
            self.sync_hover_full(surface, config, ctx, utc_offset);
        } else if self.dirty.contains(ruler_flag) {
            self.dirty.remove(ruler_flag);
            let ruler_eval = self.chart_state(surface).ruler_eval;
            if let Some(ch) = self.chart_surface_mut(surface) {
                let (pw, ph) = ch.plot_size(ctx.ui.window);
                ch.sync_ruler_overlay(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    ruler_eval.as_ref(),
                    pw,
                    ph,
                );
            }
        } else if self.dirty.contains(cursor_y_flag) {
            self.dirty.remove(cursor_y_flag);
            if let Some((lx, ly)) = self.chart_state(surface).hover_local
                && let Some(ch) = self.chart_surface_mut(surface)
            {
                ch.sync_hover_cursor_y_motion_only(ctx.ui.window, &ctx.ui.theme, lx, ly);
            }
        }
    }

    fn sync_legend_only(
        &mut self,
        surface: ChartSurfaceId,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
    ) {
        let locale = ctx.host.language.current();
        let prob_scale = match surface {
            ChartSurfaceId::Main => self.vig_scale_factor(config),
            ChartSurfaceId::Detail => 1.0,
        };
        let mut chips: Vec<LegendChipInfo> = Vec::with_capacity(MAX_PINNED_MARKETS);
        let legs: Vec<PredictionLegRef> = self.legs_for_surface(surface).to_vec();
        for leg in &legs {
            let slot = self.color_slot_for_surface(surface, leg).unwrap_or(0);
            let color = ctx.ui.theme.series_color(usize::from(slot));
            let use_leg = self.use_leg_label(surface, leg);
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
            let st = self.chart_state(surface);
            let hidden = st.hidden_legs.contains(leg);
            let dimmed = st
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
        if let Some(chart) = self.chart_surface_mut(surface) {
            chart.sync_legend(ctx.ui.window, &ctx.ui.theme, &chips);
        }
    }

    fn sync_base_chart(
        &mut self,
        surface: ChartSurfaceId,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        utc_offset: time::UtcOffset,
        sync_legend: bool,
    ) {
        let Some((pw, ph)) = self
            .chart_surface_mut(surface)
            .map(|c| c.plot_size(ctx.ui.window))
        else {
            return;
        };

        let is_dist =
            surface == ChartSurfaceId::Main && config.chart_mode == ChartMode::Distribution;
        let awaiting_detail_legs = surface == ChartSurfaceId::Detail
            && self.detail_chart.series_loading
            && self.detail_chart.loading_range == Some(config.range)
            && !self
                .series
                .missing_legs(self.series.detail_visible_legs(), config.range)
                .is_empty();

        let pre_overlay = if is_dist {
            if self.event_detail_loading {
                Some(ChartOverlayState::Loading)
            } else if let Some(err) = &self.event_detail_error
                && self.cached_dist.is_none()
            {
                Some(ChartOverlayState::Error(err.clone()))
            } else {
                None
            }
        } else if awaiting_detail_legs {
            Some(ChartOverlayState::Loading)
        } else {
            let st = self.chart_state(surface);
            let has_any_visible_points = self.legs_for_surface(surface).iter().any(|leg| {
                !st.hidden_legs.contains(leg)
                    && self
                        .series
                        .get(leg, config.range)
                        .is_some_and(|b| !b.is_empty() || !b.candles_f32.is_empty())
            });
            if !has_any_visible_points {
                if st.series_loading
                    && (st.loading_range.is_none() || st.loading_range == Some(config.range))
                {
                    Some(ChartOverlayState::Loading)
                } else {
                    st.series_error.clone().map(ChartOverlayState::Error)
                }
            } else {
                None
            }
        };

        if !(pw.is_finite() && pw > 1.0 && ph.is_finite() && ph > 1.0) {
            if let Some(ov) = pre_overlay
                && let Some(chart) = self.chart_surface_mut(surface)
            {
                chart.set_overlay_state(&mut ctx.ui, &ctx.host.language, ov);
            }
            if sync_legend {
                self.sync_legend_only(surface, config, ctx);
            }
            return;
        }

        if awaiting_detail_legs {
            if sync_legend {
                self.sync_legend_only(surface, config, ctx);
            }
            if let Some(chart) = self.chart_surface_mut(surface) {
                chart.set_overlay_state(
                    &mut ctx.ui,
                    &ctx.host.language,
                    ChartOverlayState::Loading,
                );
            }
            self.detail_chart.cached_base_scene = None;
            return;
        }

        match surface {
            ChartSurfaceId::Main => record_base_chart_build(),
            ChartSurfaceId::Detail => record_detail_base_chart_build(),
        }

        let prob_scale = match surface {
            ChartSurfaceId::Main => self.vig_scale_factor(config),
            ChartSurfaceId::Detail => 1.0,
        };

        if sync_legend {
            self.sync_legend_only(surface, config, ctx);
        }

        if is_dist {
            let (ready_w, ready_h) = self.chart.as_ref().map_or((pw, ph), |c| {
                c.effective_ready_plot_size(ctx.ui.window, &ctx.ui.theme, true)
            });
            let (build_w, build_h) =
                if ready_w.is_finite() && ready_w > 1.0 && ready_h.is_finite() && ready_h > 1.0 {
                    (ready_w, ready_h)
                } else {
                    (pw, ph)
                };
            let plot = compute_safe_plot_rect(build_w, build_h, 6.0, 4.0, 6.0, 4.0);
            let mut dist_scene = build_distribution_scene(
                self.cached_dist.as_ref(),
                plot,
                &ctx.ui.theme,
                &mut self.scene_scratch,
            );
            let ov = if self.event_detail_loading {
                ChartOverlayState::Loading
            } else if let Some(err) = &self.event_detail_error
                && self.cached_dist.is_none()
            {
                ChartOverlayState::Error(err.clone())
            } else if dist_scene.is_empty {
                ChartOverlayState::Empty(ctx.text("widget.prediction_market.chart.dist_empty"))
            } else {
                ChartOverlayState::None
            };
            let (sync_w, sync_h) = if !matches!(ov, ChartOverlayState::None) {
                (pw, ph)
            } else {
                (build_w, build_h)
            };
            if let Some(chart) = &mut self.chart {
                chart.set_overlay_state(&mut ctx.ui, &ctx.host.language, ov);
                chart.sync_distribution_base(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    &ctx.host.language,
                    &mut dist_scene,
                    self.cached_dist.as_ref(),
                    sync_w,
                    sync_h,
                );
            }
            self.main_chart.cached_base_scene = None;
            return;
        }

        let (ready_w, ready_h) = self.chart_surface_mut(surface).map_or((pw, ph), |c| {
            c.effective_ready_plot_size(ctx.ui.window, &ctx.ui.theme, false)
        });
        let (build_w, build_h) =
            if ready_w.is_finite() && ready_w > 1.0 && ready_h.is_finite() && ready_h > 1.0 {
                (ready_w, ready_h)
            } else {
                (pw, ph)
            };
        let plot = compute_safe_plot_rect(build_w, build_h, 6.0, 4.0, 6.0, 4.0);

        let show_candles = config.show_candles && self.surface_has_candles(surface, config);
        let legs: Vec<PredictionLegRef> = self.legs_for_surface(surface).to_vec();
        let viewport = self.chart_state(surface).viewport;
        let mut inputs: Vec<SeriesSceneInput<'_>> = Vec::with_capacity(MAX_PINNED_MARKETS);
        for leg in &legs {
            if self.chart_state(surface).hidden_legs.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, config.range) {
                let slot = self.color_slot_for_surface(surface, leg).unwrap_or(0);
                inputs.push(SeriesSceneInput {
                    leg,
                    label: SmolStr::new_static(""),
                    color_slot: slot,
                    buffer: buf,
                    prob_scale,
                });
            }
        }

        let allow_bid_ask = match surface {
            ChartSurfaceId::Main => true,
            ChartSurfaceId::Detail => self.service.active_book_leg().is_some_and(|bl| {
                Some(bl.market.market_id.as_str()) == config.detail_market_id.as_deref()
            }),
        };
        let bid_ask = if allow_bid_ask {
            match (
                self.book_snapshot.best_bid.and_then(|d| d.to_f64()),
                self.book_snapshot.best_ask.and_then(|d| d.to_f64()),
            ) {
                (Some(b), Some(a)) => Some((b, a)),
                _ => None,
            }
        } else {
            None
        };
        let opts = BaseSceneOptions {
            scale: config.chart_scale,
            unit: config.odds_unit,
            curve_style: config.curve_style,
            show_candles,
            show_volume: config.show_volume,
            show_area: config.show_area,
            show_midline_50: config.show_midline_50,
            show_bid_ask_guides: config.show_bid_ask_guides && allow_bid_ask,
            bid_ask,
            utc_offset,
        };

        let mut scene = build_base_scene(
            &inputs,
            &viewport,
            plot,
            &opts,
            &ctx.ui.theme,
            &ctx.host.language,
            &mut self.scene_scratch,
        );

        let st = self.chart_state(surface);
        let ov = if !scene.is_empty {
            ChartOverlayState::None
        } else if st.series_loading {
            ChartOverlayState::Loading
        } else if let Some(err) = &st.series_error {
            ChartOverlayState::Error(err.clone())
        } else {
            ChartOverlayState::Empty(ctx.text("widget.prediction_market.no_series_data"))
        };
        let show_back_latest = !scene.is_empty && !viewport.is_following_latest;
        let (sync_w, sync_h) = if scene.is_empty {
            (pw, ph)
        } else {
            (build_w, build_h)
        };
        if let Some(chart) = self.chart_surface_mut(surface) {
            chart.set_overlay_state(&mut ctx.ui, &ctx.host.language, ov);
            chart.sync_trend_base(
                ctx.ui.window,
                &ctx.ui.theme,
                &mut scene,
                sync_w,
                sync_h,
                show_back_latest,
            );
        }
        self.chart_state_mut(surface).cached_base_scene = Some(scene);
        if surface == ChartSurfaceId::Main {
            self.sync_book_projection_line(ctx);
        }
    }

    fn sync_hover_full(
        &mut self,
        surface: ChartSurfaceId,
        config: &PredictionMarketTabConfig,
        ctx: &mut WidgetContext<'_>,
        utc_offset: time::UtcOffset,
    ) {
        let Some((lx, ly)) = self.chart_state(surface).hover_local else {
            self.clear_hover_state(surface, ctx);
            return;
        };
        let Some(base) = self.chart_state(surface).cached_base_scene.as_ref() else {
            self.clear_hover_state(surface, ctx);
            return;
        };
        if base.is_empty
            || (surface == ChartSurfaceId::Main && config.chart_mode != ChartMode::Trend)
        {
            self.clear_hover_state(surface, ctx);
            return;
        }

        let locale = ctx.host.language.current();
        let prob_scale = match surface {
            ChartSurfaceId::Main => self.vig_scale_factor(config),
            ChartSurfaceId::Detail => 1.0,
        };
        let legs: Vec<PredictionLegRef> = self.legs_for_surface(surface).to_vec();
        let mut inputs: Vec<SeriesSceneInput<'_>> = Vec::with_capacity(MAX_PINNED_MARKETS);
        for leg in &legs {
            if self.chart_state(surface).hidden_legs.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, config.range) {
                let use_leg = self.use_leg_label(surface, leg);
                inputs.push(SeriesSceneInput {
                    leg,
                    label: self.translated_series_label(
                        leg,
                        use_leg,
                        config.ai_translate_enabled,
                        locale,
                    ),
                    color_slot: self.color_slot_for_surface(surface, leg).unwrap_or(0),
                    buffer: buf,
                    prob_scale,
                });
            }
        }

        let Some(base) = self.chart_state(surface).cached_base_scene.as_ref() else {
            return;
        };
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
            self.clear_hover_state(surface, ctx);
            return;
        };

        match surface {
            ChartSurfaceId::Main => record_hover_update(),
            ChartSurfaceId::Detail => record_detail_hover_update(),
        }
        let ruler_eval = {
            let st = self.chart_state_mut(surface);
            st.last_hover_snapped_ts = Some(eval.snapped_ts_ms);
            st.hover_active = true;
            st.ruler_eval
        };
        if let Some(chart) = self.chart_surface_mut(surface) {
            let (pw, ph) = chart.plot_size(ctx.ui.window);
            chart.sync_hover_full(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                &eval,
                ruler_eval.as_ref(),
                config.show_future_dimming,
                lx,
                ly,
                pw,
                ph,
            );
        }
    }

    fn peek_snapped_ts(
        &self,
        surface: ChartSurfaceId,
        cursor_x: f32,
        range: PredictionRange,
    ) -> Option<i64> {
        let st = self.chart_state(surface);
        let base = st.cached_base_scene.as_ref()?;
        if base.is_empty {
            return None;
        }
        snap_hover_timestamp(
            self.legs_for_surface(surface)
                .iter()
                .filter(|leg| !st.hidden_legs.contains(*leg))
                .filter_map(|leg| self.series.get(leg, range))
                .map(|buf| {
                    let n = buf.timestamps_ms.len().min(buf.probs.len());
                    &buf.timestamps_ms[..n]
                }),
            &base.viewport,
            base.plot,
            cursor_x,
        )
    }

    fn compute_ruler_anchor(
        &self,
        surface: ChartSurfaceId,
        x: f32,
        y: f32,
        range: PredictionRange,
        prob_scale: f64,
    ) -> Option<RangeRulerAnchor> {
        let base = self.chart_state(surface).cached_base_scene.as_ref()?;
        if base.is_empty {
            return None;
        }
        let ts_ms = self.peek_snapped_ts(surface, x, range)?;
        let sx = clamp_f32(
            base.viewport.ts_to_x(ts_ms, base.plot),
            base.plot.x,
            base.plot.x + base.plot.width,
        );
        let (prob, sy) = self.primary_prob_at_ts(surface, ts_ms, range, prob_scale, y, base);
        Some(RangeRulerAnchor {
            ts_ms,
            prob,
            x: sx,
            y: sy,
        })
    }

    fn compute_ruler_eval(
        &self,
        surface: ChartSurfaceId,
        anchor: RangeRulerAnchor,
        x: f32,
        y: f32,
        range: PredictionRange,
        prob_scale: f64,
    ) -> Option<RangeRulerEval> {
        let base = self.chart_state(surface).cached_base_scene.as_ref()?;
        if base.is_empty {
            return None;
        }
        let end_ts = self.peek_snapped_ts(surface, x, range)?;
        let end_x = clamp_f32(
            base.viewport.ts_to_x(end_ts, base.plot),
            base.plot.x,
            base.plot.x + base.plot.width,
        );
        let (end_prob, end_y) =
            self.primary_prob_at_ts(surface, end_ts, range, prob_scale, y, base);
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
        surface: ChartSurfaceId,
        ts_ms: i64,
        range: PredictionRange,
        prob_scale: f64,
        fallback_y: f32,
        base: &BaseScene,
    ) -> (f64, f32) {
        let hidden = &self.chart_state(surface).hidden_legs;
        let sample_ctx = CurveSampleCtx {
            viewport: &base.viewport,
            plot: base.plot,
            y_transform: &base.y_transform,
            curve_style: base.curve_style,
        };
        for leg in self.legs_for_surface(surface) {
            if hidden.contains(leg) {
                continue;
            }
            if let Some(buf) = self.series.get(leg, range)
                && let Some(sample) = sample_series_at_ts(
                    &buf.timestamps_ms,
                    &buf.probs,
                    prob_scale,
                    ts_ms,
                    sample_ctx,
                )
            {
                return (sample.prob, sample.point_y);
            }
        }
        let cy = clamp_f32(fallback_y, base.plot.y, base.plot.y + base.plot.height);
        (base.y_transform.y_to_prob(cy, base.plot), cy)
    }

    fn sync_book_projection_line(&mut self, ctx: &mut WidgetContext<'_>) {
        let proj_y = match (
            self.projected_book_price,
            &self.main_chart.cached_base_scene,
        ) {
            (Some(price), Some(base)) if !base.is_empty => {
                Some(base.y_transform.prob_to_y(price, base.plot))
            }
            _ => None,
        };
        if let Some(ch) = &mut self.chart {
            ch.sync_book_projection_line(ctx.ui.window, proj_y);
        }
    }

    fn clear_hover_state(&mut self, surface: ChartSurfaceId, ctx: &mut WidgetContext<'_>) {
        let st = self.chart_state_mut(surface);
        st.hover_local = None;
        st.last_hover_snapped_ts = None;
        st.hover_active = false;
        if let Some(ch) = self.chart_surface_mut(surface) {
            ch.clear_hover(ctx.ui.window, &ctx.ui.theme);
        }
    }

    fn clear_ruler_state(&mut self, surface: ChartSurfaceId, ctx: &mut WidgetContext<'_>) {
        let st = self.chart_state_mut(surface);
        st.ruler_anchor = None;
        st.ruler_eval = None;
        if let Some(ch) = self.chart_surface_mut(surface) {
            ch.clear_ruler(ctx.ui.window);
        }
    }

    fn resync_main_series_legs(
        &mut self,
        tab: &InstrumentTabSlot<PredictionMarketTabConfig, PredictionMarketWarm>,
        ctx: &WidgetContext<'_>,
    ) {
        if let Some(detail) = &self.event_detail {
            let _ = self
                .series
                .sync_event_detail(detail, &tab.config.pinned_market_ids);
            if let Some(event) = Self::resolve_target_event(tab)
                && let Some(src) = ctx.host.service::<dyn MarketDataSource>()
            {
                self.maybe_fetch_missing_main_series(&src, &event, &tab.config, false);
            }
        }
        self.dirty.insert(
            DirtyFlags::TOOLBAR
                | DirtyFlags::MAIN_BASE_CHART
                | DirtyFlags::MAIN_LEGEND
                | DirtyFlags::OUTCOMES
                | DirtyFlags::STREAMS
                | DirtyFlags::POPOVER_SYNC,
        );
    }

    fn reset_detail_book_trades(&mut self) {
        self.service.stop_book_subscription();
        self.service.stop_trades_subscription();
        self.book.clear();
        self.book_snapshot = GroupedBookSnapshot::default();
        self.trades.clear();
        self.book_overlay = BookOverlayState::Loading;
        self.book_loading = false;
        self.trades_loading = false;
        self.trades_error = None;
        self.last_book_window_rows = DEFAULT_BOOK_WINDOW_ROWS;
        self.projected_book_price = None;
    }

    fn stream_leg_fallback_prob(&self, config: &PredictionMarketTabConfig) -> Option<f64> {
        let leg = self.stream_target_leg(config)?;
        let detail = self.event_detail.as_ref()?;
        detail
            .markets
            .iter()
            .flat_map(|m| m.legs.iter())
            .find(|l| l.leg == leg)
            .and_then(|l| l.probability)
            .and_then(|d| d.to_f64())
            .filter(|p| p.is_finite())
    }

    fn leg_matches_summary_lead(&self, leg: &PredictionLegRef) -> bool {
        self.summary_lead_market()
            .is_some_and(|m| m.market == leg.market)
    }

    fn surface_has_candles(
        &self,
        surface: ChartSurfaceId,
        config: &PredictionMarketTabConfig,
    ) -> bool {
        let hidden = &self.chart_state(surface).hidden_legs;
        self.legs_for_surface(surface).iter().any(|leg| {
            !hidden.contains(leg)
                && self
                    .series
                    .get(leg, config.range)
                    .is_some_and(|b| !b.candles_f32.is_empty())
        })
    }

    fn chart_options_availability(
        &self,
        config: &PredictionMarketTabConfig,
    ) -> ChartOptionsAvailability {
        let detail_chart_visible = self.detail_host_mode != DetailHostMode::Hidden
            && config.detail_tab == DetailTab::YesNoChart;
        let main_trend = config.chart_mode == ChartMode::Trend;
        let trend_active = main_trend || detail_chart_visible;

        let mut has_candles = false;
        let mut has_volume = false;
        let mut inspect = |legs: &[PredictionLegRef], hidden: &AHashSet<PredictionLegRef>| {
            for leg in legs {
                if hidden.contains(leg) {
                    continue;
                }
                if let Some(buf) = self.series.get(leg, config.range)
                    && !buf.candles_f32.is_empty()
                {
                    has_candles = true;
                    if buf
                        .candles_f32
                        .iter()
                        .any(|c| c.volume.is_finite() && c.volume > 0.0)
                    {
                        has_volume = true;
                    }
                }
            }
        };
        if main_trend {
            inspect(self.series.visible_legs(), &self.main_chart.hidden_legs);
        }
        if detail_chart_visible {
            inspect(
                self.series.detail_visible_legs(),
                &self.detail_chart.hidden_legs,
            );
        }

        let active_main = self
            .series
            .visible_legs()
            .iter()
            .filter(|l| !self.main_chart.hidden_legs.contains(*l))
            .count();
        let active_detail = self
            .series
            .detail_visible_legs()
            .iter()
            .filter(|l| !self.detail_chart.hidden_legs.contains(*l))
            .count();
        let is_single_series =
            (main_trend && active_main == 1) || (detail_chart_visible && active_detail == 1);

        ChartOptionsAvailability {
            trend_active,
            has_candles,
            has_volume,
            is_single_series,
            supports_vig: self.supports_vig(),
            has_distribution: self.cached_dist.is_some(),
        }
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

    fn use_leg_label(&self, surface: ChartSurfaceId, leg: &PredictionLegRef) -> bool {
        if surface == ChartSurfaceId::Detail {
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
        prefer_leg_label: bool,
        ai_translate: bool,
        locale: Locale,
    ) -> SmolStr {
        if ai_translate && !prefer_leg_label {
            let key = format_smolstr!("mkt:{}", leg.market.market_id);
            if let Some(t) = self.translations.get(locale, key.as_str()) {
                return SmolStr::new(t);
            }
        }
        self.series.display_series_label(leg, prefer_leg_label)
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

        let lead = self.summary_lead_market();
        let lead_leg = lead.and_then(primary_leg_of_market);
        let oracle_status = if detail.oracle_status != PredictionOracleStatus::Active {
            detail.oracle_status
        } else {
            aggregate_oracle_status(detail.markets.iter().map(|m| m.oracle_status))
        };
        let resolved_outcome = lead.and_then(|m| m.resolved_outcome.clone());

        let book_matches_lead = self
            .service
            .active_book_leg()
            .is_some_and(|bl| lead.is_some_and(|m| bl.market == m.market));

        let series_prob = lead_leg
            .as_ref()
            .and_then(|leg| self.series.get(leg, config.range))
            .and_then(|b| b.latest_prob())
            .map(f64::from);
        let static_prob = lead.and_then(|m| {
            let lr = lead_leg.as_ref()?;
            m.legs
                .iter()
                .find(|l| &l.leg == lr)
                .and_then(|l| l.probability)
                .and_then(|d| d.to_f64())
                .filter(|p| p.is_finite())
        });
        let fallback_prob = series_prob.or(static_prob).or_else(|| {
            self.series
                .visible_legs()
                .first()
                .and_then(|leg| self.series.get(leg, config.range))
                .and_then(|b| b.latest_prob())
                .map(f64::from)
        });

        let headline = if book_matches_lead && self.book_snapshot.headline.is_some() {
            self.book_snapshot.headline
        } else {
            compute_headline_price(
                lead.and_then(|m| m.best_bid).and_then(|d| d.to_f64()),
                lead.and_then(|m| m.best_ask).and_then(|d| d.to_f64()),
                if book_matches_lead {
                    self.book_snapshot.last_trade_price
                } else {
                    None
                },
                fallback_prob,
                lead.and_then(|m| m.tick_size).and_then(|d| d.to_f64()),
            )
        };

        let (probs, is_binary) = overround_probs_for_detail(detail);
        let overround = compute_overround(detail.mutually_exclusive, &probs, is_binary);

        let end_time_ms = lead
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
            change_24h: lead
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

    fn supports_tab_pick_action(&self) -> bool {
        false
    }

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
        config.detail_market_id = None;
        config.detail_leg_id = None;
        config.detail_dismissed_by_user = false;
        config.detail_tab = DetailTab::YesNoChart;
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

        self.pending_post_layout_sync = false;
        self.post_layout_pass = 0;
        self.event_detail_loading = false;
        self.event_detail_error = None;
        self.scanner_manual_refreshing = false;
        self.trades_loading = false;
        self.trades_error = None;
        self.cancel_translation_state();
        self.detail_modal_requested = false;
        self.detail_host_mode = DetailHostMode::Hidden;
        if let Some(sub) = &mut self.subpanel {
            sub.close_detail_modal(ctx.ui.window);
        }
        self.clear_hover_state(ChartSurfaceId::Main, ctx);
        self.clear_hover_state(ChartSurfaceId::Detail, ctx);
        self.main_chart.reset_all();
        self.detail_chart.reset_all();
        self.projected_book_price = None;
        self.book.clear();
        self.book_loading = false;
        self.last_book_window_rows = DEFAULT_BOOK_WINDOW_ROWS;

        if let Some(warm) = tab.warm.take() {
            self.event_detail = warm.event_detail;
            self.series = warm.series;
            self.main_chart.viewport = warm.viewport;
            self.detail_chart.viewport = warm.detail_viewport;
            self.detail_inline_prefs = warm.detail_inline_prefs;
            self.translations = warm.translations;
            if !warm.scanner.entries().is_empty() {
                self.scanner = warm.scanner;
            }
            self.book_snapshot = warm.book_snapshot;
            self.trades = warm.trades;
        } else {
            self.event_detail = None;
            self.series.clear();
            self.detail_inline_prefs = DetailInlinePrefs::default();
            self.book_snapshot = GroupedBookSnapshot::default();
            self.trades.clear();
        }
        self.book_overlay = if self.book_snapshot.is_empty {
            BookOverlayState::Loading
        } else {
            BookOverlayState::Ready
        };

        if let Some(detail) = &self.event_detail {
            let _ = self
                .series
                .sync_event_detail(detail, &tab.config.pinned_market_ids);
            if tab.config.detail_market_id.is_some() {
                let _ = self
                    .series
                    .sync_detail_market(detail, tab.config.detail_market_id.as_deref());
            } else {
                self.series.clear_detail_legs();
            }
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
        if let Some(ch) = self
            .subpanel
            .as_ref()
            .and_then(SubPanelContainer::detail_chart)
        {
            ch.set_ruler_mode_flag(tab.config.ruler_active);
        }

        match tab.config.mode {
            WidgetMode::Scanner => {
                tab.status = WidgetStatusState::Ready;
                tab.has_content = true;
                if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                    let launched = self.service.fetch_scanner_venues(
                        &src,
                        &ctx.host.venue_states,
                        &tab.config.scanner,
                    );
                    self.mark_scanner_venues_loading(launched, false);
                }
                if !self.scanner.entries().is_empty() {
                    self.trigger_translation_if_enabled(&mut tab.config, ctx, false);
                }
            }
            WidgetMode::Monitor => {
                self.start_monitor_fetches(tab, ctx, false);
                self.maybe_auto_open_binary_detail(tab, ctx);
            }
        }
        self.dirty = DirtyFlags::ALL;
        self.flush_dirty(tab, ctx, true);
    }

    fn deactivate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.chrome.close_popovers(ctx.ui.window);
        let theme = ctx.ui.theme.clone();
        self.suspend_all_inner_loading(ctx.ui.window, &theme);
        self.pending_post_layout_sync = false;
        self.post_layout_pass = 0;
        self.scanner_manual_refreshing = false;
        self.event_detail_loading = false;
        self.event_detail_error = None;
        self.trades_loading = false;
        self.trades_error = None;
        self.cancel_translation_state();
        self.detail_modal_requested = false;
        self.detail_host_mode = DetailHostMode::Hidden;
        if let Some(sub) = &mut self.subpanel {
            sub.cancel_active_drags(ctx.ui.window);
            sub.close_detail_modal(ctx.ui.window);
        }
        self.clear_hover_state(ChartSurfaceId::Main, ctx);
        self.clear_hover_state(ChartSurfaceId::Detail, ctx);
        self.service.stop_monitor_streams();
        self.book_loading = false;
        self.last_book_window_rows = DEFAULT_BOOK_WINDOW_ROWS;

        tab.warm = Some(PredictionMarketWarm {
            event_detail: self.event_detail.take(),
            series: std::mem::take(&mut self.series),
            viewport: self.main_chart.viewport,
            detail_viewport: self.detail_chart.viewport,
            detail_inline_prefs: std::mem::take(&mut self.detail_inline_prefs),
            translations: std::mem::take(&mut self.translations),
            scanner: std::mem::take(&mut self.scanner),
            book_snapshot: std::mem::take(&mut self.book_snapshot),
            trades: std::mem::take(&mut self.trades),
        });
        self.cached_dist = None;
        self.main_chart.cached_base_scene = None;
        self.detail_chart.cached_base_scene = None;
        self.book.clear();
    }

    fn poll_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        self.post_layout_pass = 0;
        if !ctx.ui.window.is_layout_dirty() {
            self.pending_post_layout_sync = false;
        }
        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.seen_venue_gen {
            self.seen_venue_gen = venue_gen;
            match active_tab.config.mode {
                WidgetMode::Scanner => {
                    if let Some(src) = ctx.host.service::<dyn MarketDataSource>() {
                        let launched = self.service.fetch_scanner_venues(
                            &src,
                            &ctx.host.venue_states,
                            &active_tab.config.scanner,
                        );
                        self.mark_scanner_venues_loading(launched, false);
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
            let launched = self.service.poll_scanner_auto_refresh(
                ctx.is_visible(),
                &src,
                &ctx.host.venue_states,
                &active_tab.config.scanner,
            );
            self.mark_scanner_venues_loading(launched, false);
        }

        self.drain_service_events(active_tab, ctx);
        self.drain_view_actions(active_tab, ctx);

        let now_ms = self.clock.now_ms();
        let now_sec = now_ms / 1_000;
        if now_sec != self.last_countdown_sec {
            self.last_countdown_sec = now_sec;
            if active_tab.config.mode == WidgetMode::Monitor {
                let end_ms = self
                    .summary_lead_market()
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

        self.check_layout_rects(active_tab, ctx);
        self.flush_dirty(active_tab, ctx, true);
    }

    fn post_layout_active(
        &mut self,
        active_tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        if !self.pending_post_layout_sync {
            return;
        }
        self.pending_post_layout_sync = false;
        let pass = self.post_layout_pass;
        self.post_layout_pass = self.post_layout_pass.saturating_add(1);

        let _ = self.drain_post_layout_geometry_actions(active_tab, ctx);

        if active_tab.config.mode == WidgetMode::Monitor
            && active_tab.has_content
            && pass == 0
            && self.dirty.contains(DirtyFlags::SUBPANEL_LAYOUT)
        {
            let layout_mutated = self.flush_subpanel_layout_only(active_tab, ctx);
            if layout_mutated {
                self.pending_post_layout_sync = true;
                ctx.ui.window.request_post_layout_sync();
                let tier = BreakpointTier::from_width(self.body_width);
                let main_visible =
                    tier != BreakpointTier::Narrow || self.narrow_tab == NarrowTab::Trend;
                if main_visible {
                    if self
                        .chart
                        .as_ref()
                        .is_some_and(|c| c.rect_changed(ctx.ui.window))
                    {
                        self.dirty.insert(DirtyFlags::MAIN_BASE_CHART);
                    }
                    let utc_offset = ctx.host.current_time_zone(ctx.reactive);
                    self.flush_main_chart_dirty(&active_tab.config, ctx, utc_offset);
                }
                return;
            }
        }

        self.check_layout_rects(active_tab, ctx);
        self.flush_dirty(active_tab, ctx, false);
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
                    let launched = self.service.fetch_scanner_venues(
                        &src,
                        &ctx.host.venue_states,
                        &active_tab.config.scanner,
                    );
                    self.mark_scanner_venues_loading(launched, true);
                }
                self.dirty.insert(DirtyFlags::SCANNER);
            }
            WidgetMode::Monitor => {
                self.start_monitor_fetches(active_tab, ctx, true);
            }
        }
        self.check_layout_rects(active_tab, ctx);
        self.flush_dirty(active_tab, ctx, true);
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
        self.trigger_translation_if_enabled(&mut active_tab.config, ctx, false);
        self.dirty = DirtyFlags::ALL;
        self.check_layout_rects(active_tab, ctx);
        self.flush_dirty(active_tab, ctx, true);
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

fn detail_market_of<'a>(
    detail: Option<&'a PredictionEventDetail>,
    config: &PredictionMarketTabConfig,
) -> Option<&'a PredictionMarket> {
    let detail = detail?;
    let mid = config.detail_market_id.as_deref()?;
    detail
        .markets
        .iter()
        .find(|m| m.market.market_id.as_str() == mid)
}

fn summary_lead_market_of(detail: Option<&PredictionEventDetail>) -> Option<&PredictionMarket> {
    let detail = detail?;
    if detail.markets.len() <= 1 {
        return detail.markets.first();
    }
    detail
        .markets
        .iter()
        .enumerate()
        .max_by(|(ia, ma), (ib, mb)| {
            let pa = market_primary_prob(ma).unwrap_or(-1.0);
            let pb = market_primary_prob(mb).unwrap_or(-1.0);
            pa.total_cmp(&pb).then_with(|| ib.cmp(ia))
        })
        .map(|(_, m)| m)
}

fn market_primary_prob(market: &PredictionMarket) -> Option<f64> {
    let leg_ref = primary_leg_of_market(market)?;
    market
        .legs
        .iter()
        .find(|l| l.leg == leg_ref)
        .and_then(|l| l.probability)
        .and_then(|d| d.to_f64())
        .filter(|p| p.is_finite())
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

fn is_post_layout_geom_action(action: &ViewAction) -> bool {
    matches!(
        action,
        ViewAction::SubpanelBodyResized(..)
            | ViewAction::PlotResized(..)
            | ViewAction::DepthPlotResized
            | ViewAction::OutcomesListResized
            | ViewAction::BookListResized
            | ViewAction::TradesListResized
            | ViewAction::ScannerListResized
    )
}

fn failure_kind_from_status(status: LocalTranslationStatus) -> Option<TranslationFailureKind> {
    match status {
        LocalTranslationStatus::Unavailable => Some(TranslationFailureKind::Unavailable),
        LocalTranslationStatus::ModelUnset => Some(TranslationFailureKind::ModelUnset),
        LocalTranslationStatus::ModelFileMissing => Some(TranslationFailureKind::ModelFileMissing),
        LocalTranslationStatus::Failed => Some(TranslationFailureKind::Failed(
            SmolStr::new_static("model load failed"),
        )),
        LocalTranslationStatus::Standby
        | LocalTranslationStatus::Loading
        | LocalTranslationStatus::Ready => None,
    }
}

fn push_translation_failure_toast(ctx: &WidgetContext<'_>, failure: &TranslationFailureKind) {
    let key = match failure {
        TranslationFailureKind::Unavailable => "widget.prediction_market.ai.toast_unavailable",
        TranslationFailureKind::ModelUnset => "widget.prediction_market.ai.toast_model_unset",
        TranslationFailureKind::ModelFileMissing => {
            "widget.prediction_market.ai.toast_model_file_missing"
        }
        TranslationFailureKind::Failed(_) => "widget.prediction_market.ai.toast_failed",
    };
    ctx.push_toast(ToastItem::new(ToastTone::Warning, ctx.text(key)));
}
