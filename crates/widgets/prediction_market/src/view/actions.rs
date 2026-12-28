use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use market_model::{
    prediction::{PredictionEventRef, PredictionEventsSort, PredictionLegRef, PredictionRange},
    venue::VenueId,
};
use smol_str::SmolStr;
use ui::{interaction::PopupId, math::LogicalPoint, runtime::types::Dispatcher};

use crate::{
    config::{
        BookMode, ChartMode, ChartScale, CurveStyle, DetailTab, NarrowTab, OddsUnit,
        OutcomeSortField, PrimarySubpanelTab,
    },
    viewport::DetailInlineDock,
};

pub(crate) type ActionSink = Rc<RefCell<Vec<ViewAction>>>;

pub(crate) fn new_action_sink() -> ActionSink {
    Rc::new(RefCell::new(Vec::with_capacity(32)))
}

pub(crate) fn push_action(sink: &ActionSink, dispatcher: &Dispatcher, action: ViewAction) {
    sink.borrow_mut().push(action);
    dispatcher.wake();
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ChartSurfaceId {
    #[default]
    Main = 0,
    Detail = 1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TelemetrySnapshot {
    pub toolbar_rebuilds: u64,
    pub scanner_mounts: u64,
    pub subpanel_mounts: u64,
    pub detail_panel_mounts: u64,
    pub base_chart_builds: u64,
    pub detail_base_chart_builds: u64,
    pub hover_updates: u64,
    pub detail_hover_updates: u64,
    pub series_clones: u64,
}

struct ThreadTelemetry {
    toolbar_rebuilds: Cell<u64>,
    scanner_mounts: Cell<u64>,
    subpanel_mounts: Cell<u64>,
    detail_panel_mounts: Cell<u64>,
    base_chart_builds: Cell<u64>,
    detail_base_chart_builds: Cell<u64>,
    hover_updates: Cell<u64>,
    detail_hover_updates: Cell<u64>,
    series_clones: Cell<u64>,
}

impl ThreadTelemetry {
    const fn new() -> Self {
        Self {
            toolbar_rebuilds: Cell::new(0),
            scanner_mounts: Cell::new(0),
            subpanel_mounts: Cell::new(0),
            detail_panel_mounts: Cell::new(0),
            base_chart_builds: Cell::new(0),
            detail_base_chart_builds: Cell::new(0),
            hover_updates: Cell::new(0),
            detail_hover_updates: Cell::new(0),
            series_clones: Cell::new(0),
        }
    }
}

thread_local! {
    static TELEMETRY: ThreadTelemetry = const { ThreadTelemetry::new() };
}

pub(crate) fn record_toolbar_rebuild() {
    TELEMETRY.with(|t| {
        t.toolbar_rebuilds
            .set(t.toolbar_rebuilds.get().wrapping_add(1));
    });
}

pub(crate) fn record_scanner_mount() {
    TELEMETRY.with(|t| {
        t.scanner_mounts.set(t.scanner_mounts.get().wrapping_add(1));
    });
}

pub(crate) fn record_subpanel_mount() {
    TELEMETRY.with(|t| {
        t.subpanel_mounts
            .set(t.subpanel_mounts.get().wrapping_add(1));
    });
}

pub(crate) fn record_detail_panel_mount() {
    TELEMETRY.with(|t| {
        t.detail_panel_mounts
            .set(t.detail_panel_mounts.get().wrapping_add(1));
    });
}

pub(crate) fn record_base_chart_build() {
    TELEMETRY.with(|t| {
        t.base_chart_builds
            .set(t.base_chart_builds.get().wrapping_add(1));
    });
}

pub(crate) fn record_detail_base_chart_build() {
    TELEMETRY.with(|t| {
        t.detail_base_chart_builds
            .set(t.detail_base_chart_builds.get().wrapping_add(1));
    });
}

pub(crate) fn record_hover_update() {
    TELEMETRY.with(|t| {
        t.hover_updates.set(t.hover_updates.get().wrapping_add(1));
    });
}

pub(crate) fn record_detail_hover_update() {
    TELEMETRY.with(|t| {
        t.detail_hover_updates
            .set(t.detail_hover_updates.get().wrapping_add(1));
    });
}

pub fn telemetry_toolbar_rebuilds() -> u64 {
    TELEMETRY.with(|t| t.toolbar_rebuilds.get())
}

pub fn telemetry_scanner_mounts() -> u64 {
    TELEMETRY.with(|t| t.scanner_mounts.get())
}

pub fn telemetry_subpanel_mounts() -> u64 {
    TELEMETRY.with(|t| t.subpanel_mounts.get())
}

pub fn telemetry_detail_panel_mounts() -> u64 {
    TELEMETRY.with(|t| t.detail_panel_mounts.get())
}

pub fn telemetry_base_chart_builds() -> u64 {
    TELEMETRY.with(|t| t.base_chart_builds.get())
}

pub fn telemetry_detail_base_chart_builds() -> u64 {
    TELEMETRY.with(|t| t.detail_base_chart_builds.get())
}

pub fn telemetry_hover_updates() -> u64 {
    TELEMETRY.with(|t| t.hover_updates.get())
}

pub fn telemetry_detail_hover_updates() -> u64 {
    TELEMETRY.with(|t| t.detail_hover_updates.get())
}

pub fn telemetry_series_clones() -> u64 {
    TELEMETRY.with(|t| t.series_clones.get())
}

pub fn telemetry_snapshot() -> TelemetrySnapshot {
    TELEMETRY.with(|t| TelemetrySnapshot {
        toolbar_rebuilds: t.toolbar_rebuilds.get(),
        scanner_mounts: t.scanner_mounts.get(),
        subpanel_mounts: t.subpanel_mounts.get(),
        detail_panel_mounts: t.detail_panel_mounts.get(),
        base_chart_builds: t.base_chart_builds.get(),
        detail_base_chart_builds: t.detail_base_chart_builds.get(),
        hover_updates: t.hover_updates.get(),
        detail_hover_updates: t.detail_hover_updates.get(),
        series_clones: t.series_clones.get(),
    })
}

#[derive(Clone, Debug)]
pub(crate) enum ViewAction {
    BodyResized(f32, f32),
    SubpanelBodyResized(f32, f32),
    PlotResized(ChartSurfaceId),
    DepthPlotResized,
    ScannerListResized,
    OutcomesListResized,
    TradesListResized,
    BookListResized,
    SwitchToScanner,
    ReturnToMonitor,
    OpenExternalUrl,
    ScannerSelectVenue(Option<VenueId>),
    ScannerSelectCategory(Option<SmolStr>),
    ScannerSearchChanged(SmolStr),
    ScannerSelectSort(PredictionEventsSort),
    ScannerRefresh,
    ScannerToggleOverflow,
    ScannerOverflowDismissed(PopupId),
    ScannerScrollBy(f32),
    ScannerSetScroll(f32),
    ScannerOpenEvent {
        event: PredictionEventRef,
        new_tab: bool,
        force_local: bool,
    },
    ScannerConnectVenue(VenueId),
    ScannerConfigureCredentials(VenueId),
    SelectGroup(Option<SmolStr>),
    SelectRange(PredictionRange),
    SelectChartMode(ChartMode),
    ToggleChartOptionsPopover,
    OptionsPopoverDismissed(PopupId),
    SelectChartScale(ChartScale),
    SelectOddsUnit(OddsUnit),
    SelectCurveStyle(CurveStyle),
    ToggleCandles,
    ToggleVolume,
    ToggleArea,
    ToggleMidline50,
    ToggleBidAskGuides,
    ToggleFutureDimming,
    ToggleVigNormalize,
    ToggleRuler,
    ResetZoom(Option<ChartSurfaceId>),
    ToggleAiTranslate,
    ToggleSubPanelDock,
    ToggleSubPanelOpen,
    ToggleDetailInlineDock,
    DetailSplitterDragExtent {
        dock: DetailInlineDock,
        extent_px: f32,
    },
    ChartHoverMove {
        surface: ChartSurfaceId,
        x: f32,
        y: f32,
    },
    ChartHoverLeave(ChartSurfaceId),
    ChartWheelZoom {
        surface: ChartSurfaceId,
        norm_x: f64,
        delta_y: f64,
    },
    ChartDragPan {
        surface: ChartSurfaceId,
        dx_px: f64,
    },
    ChartXAxisStretchStart(ChartSurfaceId),
    ChartXAxisStretchMove {
        surface: ChartSurfaceId,
        total_dx_px: f64,
        norm_x: f64,
    },
    ChartXAxisStretchEnd(ChartSurfaceId),
    ChartRulerStart {
        surface: ChartSurfaceId,
        x: f32,
        y: f32,
    },
    ChartRulerUpdate {
        surface: ChartSurfaceId,
        x: f32,
        y: f32,
    },
    ChartRulerFinish(ChartSurfaceId),
    ChartEscape(ChartSurfaceId),
    ChartBackToLatest(ChartSurfaceId),
    LegendHover {
        surface: ChartSurfaceId,
        leg: Option<PredictionLegRef>,
    },
    LegendToggle {
        surface: ChartSurfaceId,
        leg: PredictionLegRef,
    },
    LegendSolo {
        surface: ChartSurfaceId,
        leg: PredictionLegRef,
    },
    ChartRetry(ChartSurfaceId),
    SelectNarrowTab(NarrowTab),
    SelectPrimaryTab(PrimarySubpanelTab),
    SelectDetailTab(DetailTab),
    SelectDetailLeg(SmolStr),
    OpenDetailMarket(SmolStr),
    CloseDetailPanel,
    DetailModalDismissed(PopupId),
    SplitterDragRatio(f32),
    OutcomesSortBy(OutcomeSortField),
    OutcomesTogglePin(SmolStr),
    OutcomesScrollBy(f32),
    OutcomesSetScroll(f32),
    SelectBookMode(BookMode),
    SelectBookGrouping(u32),
    BookScrollBy {
        is_ask: bool,
        delta_y: f32,
    },
    BookSetScroll {
        is_ask: bool,
        row: usize,
    },
    BookHover {
        is_ask: bool,
        position: LogicalPoint,
    },
    BookHoverLeave,
    BookRetry,
    DepthHoverMove {
        x: f32,
        y: f32,
    },
    DepthHoverLeave,
    SelectTradeMinNotional(f64),
    SelectWhaleThreshold(f64),
    ToggleWhaleSound,
    TradesScrollBy(f32),
    TradesSetScroll(f32),
    TradesRetry,
    CopyText(SmolStr),
}
