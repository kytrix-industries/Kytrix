use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use smol_str::SmolStr;
use time::{Date, UtcOffset};
use ui::{
    kit::icon::IconName, math::LogicalSize, style::Cursor, theme::MarketColorScheme, tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::LanguageState,
    status::WidgetStatusState,
};

use crate::{
    analytics::{
        BarIssuerBreakdown, EtfProjection, IssuerLeaderboardRow, LedgerSummaryStats,
        build_issuer_rows, compute_ledger_summary,
    },
    config::{CryptoEtfConfig, EtfGranularity, EtfMaPeriod, EtfView, EtfWindow},
    model::{EtfAssetMatrix, EtfError, EtfSnapshot, EtfWarm, empty_data_notice, logged_out_notice},
    scene::{
        EtfSceneScratch, FlowBaseScene, FlowBaseSceneInput, FlowHoverInput, IssuersBaseScene,
        IssuersBaseSceneInput, IssuersHoverInput,
    },
    service::{EtfStreamEvent, EtfStreamService},
    view::{
        flow_view::FlowHoverSyncArgs,
        issuers_view::ISSUERS_SUBTAB_BREAKPOINT_H_PX,
        ledger_view::{LEDGER_SUMMARY_COLLAPSE_H_PX, LedgerHeaderSyncArgs, LedgerRowsSyncArgs},
        shell::{
            ASSET_SELECT_BREAKPOINT_W_PX, EtfShellView, GRANULARITY_SELECT_BREAKPOINT_W_PX,
            KPI_WRAP_BREAKPOINT_W_PX, KpiSyncState, SHORT_KPI_BREAKPOINT_H_PX, ToolbarSyncState,
            ViewAction,
        },
    },
    viewport::{EtfViewport, VisibleRange, window_preset_bar_range},
};

thread_local! {
    static FLOW_BASE_BUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
    static FLOW_HOVER_UPDATE_COUNTER: Cell<u64> = const { Cell::new(0) };
    static ISSUERS_BASE_BUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
    static LEDGER_FULL_REBUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
}

pub fn flow_base_scene_builds_total() -> u64 {
    FLOW_BASE_BUILD_COUNTER.with(Cell::get)
}

pub fn flow_hover_updates_total() -> u64 {
    FLOW_HOVER_UPDATE_COUNTER.with(Cell::get)
}

pub fn issuers_base_builds_total() -> u64 {
    ISSUERS_BASE_BUILD_COUNTER.with(Cell::get)
}

pub fn ledger_full_rebuilds_total() -> u64 {
    LEDGER_FULL_REBUILD_COUNTER.with(Cell::get)
}

pub fn toolbar_rebuilds_total() -> u64 {
    crate::view::shell::TOOLBAR_REBUILD_COUNTER.with(Cell::get)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirtyFlags(u16);

impl DirtyFlags {
    const PROJECTION: Self = Self(1 << 0);
    const CONTROLS: Self = Self(1 << 1);
    const KPI: Self = Self(1 << 2);
    const KPI_WINDOW: Self = Self(1 << 3);
    const FLOW_BASE: Self = Self(1 << 4);
    const FLOW_HOVER: Self = Self(1 << 5);
    const ISSUERS_BASE: Self = Self(1 << 6);
    const ISSUERS_HOVER: Self = Self(1 << 7);
    const ISSUERS_TABLE: Self = Self(1 << 8);
    const ISSUERS_SCROLL: Self = Self(1 << 9);
    const LEDGER_HEADER_SUMMARY: Self = Self(1 << 10);
    const LEDGER_ROWS: Self = Self(1 << 11);
    const STATUS: Self = Self(1 << 12);
    const FLOW_HOVER_CURSOR: Self = Self(1 << 13);
    const ISSUERS_HOVER_CURSOR: Self = Self(1 << 14);

    const fn all() -> Self {
        Self((1 << 15) - 1)
    }

    const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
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

#[derive(Clone, Copy, Debug)]
enum DragState {
    Pan {
        start_screen_x: f32,
        start_right_offset: f64,
    },
    XAxisZoom {
        start_screen_x: f32,
        start_visible_bars: f64,
    },
}

pub struct CryptoEtfWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    view: EtfShellView,
    data_source: Option<Arc<dyn KytrixDataSource>>,
    service: Option<EtfStreamService>,
    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_language: Locale,
    last_market_scheme: MarketColorScheme,
    last_time_zone: UtcOffset,
    last_pane_size: (f32, f32),
    last_flow_plot_size: LogicalSize,
    last_issuers_plot_size: LogicalSize,
    last_ledger_viewport_size: (f32, f32),
    last_issuers_table_vp_h: f32,

    config: CryptoEtfConfig,
    snapshot: Option<Arc<EtfSnapshot>>,
    projection: Option<EtfProjection>,
    viewport: EtfViewport,
    viewport_initialized: bool,

    scratch: EtfSceneScratch,
    last_flow_base: Option<Box<FlowBaseScene>>,
    last_issuers_base: Option<Box<IssuersBaseScene>>,
    issuer_rows_scratch: Vec<IssuerLeaderboardRow>,
    ledger_summary_scratch: LedgerSummaryStats,
    projection_rev: u64,
    issuers_rows_epoch: u64,
    ledger_data_epoch: u64,
    ledger_summary_key: Option<(u64, EtfWindow)>,

    flow_hover_local: Option<(f32, f32)>,
    pinned_highlight_bar: Option<usize>,
    last_flow_hover_cursor: Option<(f32, f32)>,
    last_flow_hover_y_q: Option<i32>,
    last_flow_hover_bar: Option<(usize, bool)>,
    cached_bar_breakdown: Option<Box<(u64, usize, BarIssuerBreakdown)>>,
    issuers_hover_local: Option<(f32, f32)>,
    last_issuers_hover_cursor: Option<(f32, f32)>,
    last_issuers_hover_y_q: Option<i32>,
    last_issuers_hover_day: Option<usize>,
    drag_state: Option<DragState>,

    subscribed: bool,
    error: Option<EtfError>,
    pending_dirty: DirtyFlags,
    actions_scratch: Vec<ViewAction>,

    flow_base_builds: u64,
    flow_hover_updates: u64,
    issuers_base_builds: u64,
    ledger_full_rebuilds: u64,
}

impl CryptoEtfWidget {
    pub const fn toolbar_node(&self) -> NodeId {
        self.view.toolbar_node()
    }

    pub const fn kpi_strip_node(&self) -> NodeId {
        self.view.kpi_strip_node()
    }

    pub const fn kpi_card_nodes(&self) -> [NodeId; 4] {
        self.view.kpi_card_nodes()
    }

    pub const fn empty_asset_slot(&self) -> NodeId {
        self.view.empty_asset_slot()
    }

    pub fn flow_base_chart_node(&self) -> NodeId {
        self.view.flow().base_chart_node()
    }

    pub fn flow_hover_chart_node(&self) -> NodeId {
        self.view.flow().hover_chart_node()
    }

    pub fn flow_plot_canvas_box(&self) -> NodeId {
        self.view.flow().plot_canvas_box()
    }

    pub fn flow_x_axis_row(&self) -> NodeId {
        self.view.flow().x_axis_row()
    }

    pub fn flow_jump_latest_node(&self) -> NodeId {
        self.view.flow().jump_latest_node()
    }

    pub fn flow_right_axis_col_node(&self) -> NodeId {
        self.view.flow().right_axis_col_node()
    }

    pub fn flow_hover_card_root(&self) -> NodeId {
        self.view.flow().hover_card_root()
    }

    pub fn is_flow_hover_card_visible(&self) -> bool {
        self.view.flow().is_hover_card_visible()
    }

    pub fn issuers_base_chart_node(&self) -> NodeId {
        self.view.issuers().base_chart_node()
    }

    pub fn issuers_hover_chart_node(&self) -> NodeId {
        self.view.issuers().hover_chart_node()
    }

    pub fn issuers_hover_card_root(&self) -> NodeId {
        self.view.issuers().hover_card_root()
    }

    pub fn is_issuers_hover_card_visible(&self) -> bool {
        self.view.issuers().is_hover_card_visible()
    }

    pub fn issuers_rows_viewport(&self) -> NodeId {
        self.view.issuers().rows_viewport()
    }

    pub fn ledger_rows_viewport(&self) -> NodeId {
        self.view
            .ledger()
            .expect("ledger view mounted")
            .rows_viewport()
    }

    pub fn is_ledger_mounted(&self) -> bool {
        self.view.ledger().is_some()
    }

    pub const fn flow_base_builds(&self) -> u64 {
        self.flow_base_builds
    }

    pub const fn flow_hover_updates(&self) -> u64 {
        self.flow_hover_updates
    }

    pub const fn issuers_base_builds(&self) -> u64 {
        self.issuers_base_builds
    }

    pub const fn ledger_full_rebuilds(&self) -> u64 {
        self.ledger_full_rebuilds
    }

    pub const fn toolbar_rebuilds(&self) -> u64 {
        self.view.toolbar_rebuilds()
    }

    pub const fn viewport(&self) -> EtfViewport {
        self.viewport
    }

    pub fn visible_range(&self) -> VisibleRange {
        if !self.pending_dirty.contains(DirtyFlags::FLOW_BASE)
            && let Some(base) = &self.last_flow_base
        {
            return base.visible;
        }
        let Some(proj) = &self.projection else {
            return VisibleRange { start: 0, end: 0 };
        };
        let plot = crate::scene::make_plot_rect(
            self.last_flow_plot_size.width.value(),
            self.last_flow_plot_size.height.value(),
        );
        self.viewport
            .x_projection(proj.bars.len(), plot.x, plot.width)
            .visible_range(proj.bars.len())
    }

    pub fn projection(&self) -> Option<&EtfProjection> {
        self.projection.as_ref()
    }

    pub fn current_matrix(&self) -> Option<Arc<EtfAssetMatrix>> {
        self.snapshot
            .as_ref()
            .map(|snap| snap.matrix(self.config.asset))
    }

    pub fn ledger_scroll(&self) -> (f32, f32) {
        self.view
            .ledger()
            .map_or((0.0, 0.0), |ledger| (ledger.scroll_x(), ledger.scroll_y()))
    }

    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.data_source.is_none() {
            self.data_source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.service.is_none()
            && let Some(data_source) = &self.data_source
        {
            self.service = Some(EtfStreamService::new(
                Arc::clone(data_source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
        self.service.is_some()
    }

    fn has_any_data(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snap| !snap.is_empty())
    }

    fn current_asset_has_data(&self) -> bool {
        self.current_matrix().is_some_and(|m| !m.is_empty())
    }

    fn current_status(&self, lang: &LanguageState) -> (WidgetStatusState, bool) {
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(error) = &self.error {
            let has_content = self.has_any_data() && !error.is_entitlement_required();
            return (
                WidgetStatusState::Failed(error.to_failure_spec(lang)),
                has_content,
            );
        }
        match &self.snapshot {
            Some(snap) if snap.is_empty() => {
                (WidgetStatusState::Waiting(empty_data_notice(lang)), false)
            }
            Some(_) => (WidgetStatusState::Ready, true),
            None if self.subscribed => (WidgetStatusState::Loading, false),
            None => (WidgetStatusState::Connecting, false),
        }
    }

    fn start_for_current_account(&mut self, ctx: &mut WidgetContext<'_>) {
        self.release_active_drag(ctx);
        self.flow_hover_local = None;
        self.pinned_highlight_bar = None;
        self.last_flow_hover_cursor = None;
        self.last_flow_hover_y_q = None;
        self.last_flow_hover_bar = None;
        self.cached_bar_breakdown = None;
        self.issuers_hover_local = None;
        self.last_issuers_hover_cursor = None;
        self.last_issuers_hover_y_q = None;
        self.last_issuers_hover_day = None;
        self.ledger_summary_key = None;

        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.error = None;
        self.subscribed = false;

        if self.account_id.is_none() {
            self.snapshot = None;
            self.projection = None;
            self.last_flow_base = None;
            self.last_issuers_base = None;
            self.pending_dirty = DirtyFlags::all();
            self.pending_dirty
                .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
            return;
        }

        if !self.ensure_service(ctx) {
            self.error = Some(EtfError::Unavailable);
            self.pending_dirty = DirtyFlags::all();
            self.pending_dirty
                .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
            return;
        }

        if let Some(service) = self.service.as_mut() {
            service.start();
        }

        self.pending_dirty = DirtyFlags::all();
        self.pending_dirty
            .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
    }

    fn release_active_drag(&mut self, ctx: &mut WidgetContext<'_>) {
        match self.drag_state.take() {
            Some(DragState::Pan { .. }) => {
                ctx.ui
                    .window
                    .release_pointer(self.view.flow().plot_canvas_box());
            }
            Some(DragState::XAxisZoom { .. }) => {
                ctx.ui.window.release_pointer(self.view.flow().x_axis_row());
            }
            None => {}
        }
    }

    fn rebuild_projection(&mut self) {
        self.last_flow_base = None;
        self.last_issuers_base = None;
        self.last_flow_hover_cursor = None;
        self.last_flow_hover_y_q = None;
        self.last_flow_hover_bar = None;
        self.last_issuers_hover_cursor = None;
        self.last_issuers_hover_y_q = None;
        self.last_issuers_hover_day = None;
        self.cached_bar_breakdown = None;
        self.ledger_summary_key = None;
        self.projection_rev = self.projection_rev.wrapping_add(1).max(1);
        self.ledger_data_epoch = self.ledger_data_epoch.wrapping_add(1).max(1);
        let Some(matrix) = self.current_matrix() else {
            self.projection = None;
            return;
        };
        if matrix.is_empty() {
            self.projection = None;
            return;
        }
        let mask = self.config.selected_mask(&matrix);
        self.projection = Some(EtfProjection::build(&matrix, mask, self.config.granularity));
    }

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(service) = self.service.as_mut() else {
            return;
        };
        let events = service.drain_events();
        for event in events {
            match event {
                EtfStreamEvent::Connecting => {
                    self.subscribed = false;
                    self.pending_dirty.insert(DirtyFlags::STATUS);
                }
                EtfStreamEvent::Active => {
                    self.subscribed = true;
                    if !self
                        .error
                        .as_ref()
                        .is_some_and(EtfError::is_entitlement_required)
                    {
                        self.error = None;
                    }
                    self.pending_dirty.insert(DirtyFlags::STATUS);
                }
                EtfStreamEvent::Loaded(snapshot) => {
                    let changed = self
                        .snapshot
                        .as_ref()
                        .is_none_or(|prev| prev.as_ref() != snapshot.as_ref());
                    let old_end_dates: Vec<Date> = self
                        .projection
                        .as_ref()
                        .map(|p| p.bars.iter().map(|b| b.end_date).collect())
                        .unwrap_or_default();

                    let matrix = snapshot.matrix(self.config.asset);
                    if self.config.sanitize_for_asset(&matrix) {
                        ctx.mark_config_dirty();
                    }
                    self.snapshot = Some(snapshot);
                    self.error = None;
                    if changed {
                        self.flow_hover_local = None;
                        self.pinned_highlight_bar = None;
                        self.issuers_hover_local = None;
                        self.rebuild_projection();
                        if let Some(proj) = &self.projection {
                            if !old_end_dates.is_empty() {
                                let new_end_dates: Vec<Date> =
                                    proj.bars.iter().map(|b| b.end_date).collect();
                                self.viewport
                                    .reconcile_after_snapshot(&old_end_dates, &new_end_dates);
                            } else if !self.viewport_initialized {
                                self.viewport
                                    .apply_window_preset(self.config.window, &proj.bars);
                                self.viewport_initialized = true;
                            } else {
                                self.viewport.clamp(proj.bars.len());
                            }
                        }
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        self.pending_dirty.insert(DirtyFlags::KPI);
                        self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                        self.pending_dirty.remove(DirtyFlags::PROJECTION);
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                    }
                    self.pending_dirty.insert(DirtyFlags::STATUS);
                }
                EtfStreamEvent::Failed(error) => {
                    self.subscribed = false;
                    if error.is_entitlement_required() && self.snapshot.take().is_some() {
                        self.flow_hover_local = None;
                        self.pinned_highlight_bar = None;
                        self.last_flow_hover_cursor = None;
                        self.last_flow_hover_y_q = None;
                        self.last_flow_hover_bar = None;
                        self.issuers_hover_local = None;
                        self.last_issuers_hover_cursor = None;
                        self.last_issuers_hover_y_q = None;
                        self.last_issuers_hover_day = None;
                        self.projection = None;
                        self.last_flow_base = None;
                        self.last_issuers_base = None;
                        self.pending_dirty.insert(DirtyFlags::all());
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                    }
                    self.error = Some(error);
                    self.pending_dirty.insert(DirtyFlags::STATUS);
                }
            }
        }
    }

    fn handle_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        self.actions_scratch.clear();
        self.view.drain_actions(&mut self.actions_scratch);
        let mut actions = std::mem::take(&mut self.actions_scratch);

        for action in actions.drain(..) {
            match action {
                ViewAction::SelectView(next_view) => {
                    if self.config.view != next_view {
                        let prev_view = self.config.view;
                        self.release_active_drag(ctx);
                        if prev_view == EtfView::Flow {
                            self.flow_hover_local = None;
                            self.last_flow_hover_cursor = None;
                            self.last_flow_hover_y_q = None;
                            self.last_flow_hover_bar = None;
                        }
                        if prev_view == EtfView::Issuers {
                            self.issuers_hover_local = None;
                            self.last_issuers_hover_cursor = None;
                            self.last_issuers_hover_y_q = None;
                            self.last_issuers_hover_day = None;
                        }
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                        self.config.view = next_view;
                        ctx.mark_config_dirty();
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        self.pending_dirty.insert(DirtyFlags::KPI);
                        match next_view {
                            EtfView::Flow => {
                                self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                                self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                            }
                            EtfView::Issuers => {
                                self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                                self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                                self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                            }
                            EtfView::Ledger => {
                                self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                                self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                            }
                        }
                    }
                }
                ViewAction::SelectAsset(next_asset) => {
                    if self.config.asset != next_asset {
                        self.release_active_drag(ctx);
                        self.config.asset = next_asset;
                        self.config.selected_funds.clear();
                        self.flow_hover_local = None;
                        self.pinned_highlight_bar = None;
                        self.issuers_hover_local = None;
                        self.view.issuers_mut().reset_scroll();
                        if let Some(ledger) = self.view.ledger_mut() {
                            ledger.reset_scroll();
                        }
                        ctx.mark_config_dirty();
                        self.rebuild_projection();
                        if let Some(proj) = &self.projection {
                            self.viewport
                                .apply_window_preset(self.config.window, &proj.bars);
                            self.viewport_initialized = true;
                        }
                        self.pending_dirty.insert(DirtyFlags::all());
                        self.pending_dirty.remove(DirtyFlags::PROJECTION);
                        self.pending_dirty.remove(DirtyFlags::STATUS);
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                    }
                }
                ViewAction::SelectSelectedFunds(mut funds) => {
                    if let Some(matrix) = self.current_matrix() {
                        self.config.selected_funds = std::mem::take(&mut funds);
                        self.config.sanitize_for_asset(&matrix);
                        self.pinned_highlight_bar = None;
                        ctx.mark_config_dirty();
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                        self.pending_dirty.insert(DirtyFlags::PROJECTION);
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    }
                }
                ViewAction::SelectGranularity(next_gran) => {
                    if self.config.granularity != next_gran {
                        self.release_active_drag(ctx);
                        self.config.granularity = next_gran;
                        self.flow_hover_local = None;
                        self.pinned_highlight_bar = None;
                        if let Some(ledger) = self.view.ledger_mut() {
                            ledger.reset_scroll();
                        }
                        ctx.mark_config_dirty();
                        self.rebuild_projection();
                        if let Some(proj) = &self.projection {
                            self.viewport
                                .apply_window_preset(self.config.window, &proj.bars);
                        }
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        self.pending_dirty.insert(DirtyFlags::KPI);
                        self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                        self.pending_dirty.remove(DirtyFlags::PROJECTION);
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                    }
                }
                ViewAction::SelectWindow(next_window) => {
                    if self.config.window != next_window {
                        self.config.window = next_window;
                        self.pinned_highlight_bar = None;
                        ctx.mark_config_dirty();
                    }
                    if let Some(proj) = &self.projection {
                        self.viewport
                            .apply_window_preset(self.config.window, &proj.bars);
                        self.viewport_initialized = true;
                    }
                    self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    self.pending_dirty.insert(DirtyFlags::KPI);
                    self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                    self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                    self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                    self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                    self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                    self.ledger_data_epoch = self.ledger_data_epoch.wrapping_add(1).max(1);
                    self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                    self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                    self.pending_dirty
                        .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
                }
                ViewAction::SetBarMode(mode) => {
                    if self.config.bar_mode != mode {
                        self.config.bar_mode = mode;
                        ctx.mark_config_dirty();
                        self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                    }
                }
                ViewAction::ToggleShowCumulative => {
                    self.config.show_cumulative = !self.config.show_cumulative;
                    ctx.mark_config_dirty();
                    self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                    self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                    self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                }
                ViewAction::SetMaPeriod(ma) => {
                    if self.config.ma_period != ma {
                        self.config.ma_period = ma;
                        ctx.mark_config_dirty();
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        if self.config.granularity == EtfGranularity::Daily {
                            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                            self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        }
                    }
                }
                ViewAction::ToggleLayersPopover => {
                    self.view.toggle_layers_popover(
                        &mut ctx.ui,
                        &ctx.host.language,
                        self.config.bar_mode,
                        self.config.show_cumulative,
                        self.config.ma_period,
                        self.config.granularity,
                    );
                }
                ViewAction::LayersPopoverDismissed => {
                    self.view
                        .on_layers_popover_dismissed(ctx.ui.window, &ctx.ui.theme);
                }
                ViewAction::JumpToLatest => {
                    self.pinned_highlight_bar = None;
                    if !self.viewport.is_following_latest() {
                        self.viewport.jump_to_latest();
                        self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                        self.pending_dirty.insert(DirtyFlags::KPI_WINDOW);
                        self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                    }
                }
                ViewAction::FlowPointerMove(screen_pos) => {
                    if let Some(DragState::Pan {
                        start_screen_x,
                        start_right_offset,
                    }) = self.drag_state
                    {
                        let dx = screen_pos.x.value() - start_screen_x;
                        let plot = crate::scene::make_plot_rect(
                            self.last_flow_plot_size.width.value(),
                            self.last_flow_plot_size.height.value(),
                        );
                        let len = self.projection.as_ref().map_or(0, |p| p.bars.len());
                        if self
                            .viewport
                            .pan_by_px(start_right_offset, dx, plot.width, len)
                        {
                            self.pending_dirty.insert(DirtyFlags::KPI_WINDOW);
                            self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        }
                    } else if self.current_asset_has_data()
                        && let Some(local) =
                            self.view.flow().to_canvas_local(ctx.ui.window, screen_pos)
                    {
                        self.pinned_highlight_bar = None;
                        let (lx, ly) = local;
                        let same_bar_follow = !self.pending_dirty.intersects(
                            DirtyFlags::PROJECTION | DirtyFlags::FLOW_BASE | DirtyFlags::FLOW_HOVER,
                        ) && self.view.flow().is_hover_card_visible()
                            && ly.is_finite()
                            && self
                                .last_flow_base
                                .as_ref()
                                .zip(self.projection.as_ref())
                                .is_some_and(|(base, proj)| {
                                    let len = proj.bars.len();
                                    len > 0
                                        && base.visible.end > base.visible.start
                                        && base.proj.x_to_index(lx, len).is_some_and(|bar_idx| {
                                            self.last_flow_hover_bar == Some((bar_idx, true))
                                        })
                                });
                        if same_bar_follow && let Some(base) = &self.last_flow_base {
                            let (cx, cy) = crate::scene::clamp_plot_cursor(base.plot, lx, ly);
                            if !self.pending_dirty.contains(DirtyFlags::FLOW_HOVER_CURSOR)
                                && let Some((px, py)) = self.last_flow_hover_cursor
                                && (cx - px).abs() < 0.5
                                && (cy - py).abs() < 0.5
                            {
                                continue;
                            }
                            self.flow_hover_local = Some(local);
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER_CURSOR);
                        } else if self.flow_hover_local != Some(local) {
                            self.flow_hover_local = Some(local);
                            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        }
                    }
                }
                ViewAction::FlowPointerLeave => {
                    if self.drag_state.is_none() {
                        self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                        if self.flow_hover_local.take().is_some() {
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        }
                    }
                }
                ViewAction::FlowPointerDown(screen_pos) => {
                    if self.current_asset_has_data() {
                        self.pinned_highlight_bar = None;
                        self.drag_state = Some(DragState::Pan {
                            start_screen_x: screen_pos.x.value(),
                            start_right_offset: self.viewport.right_offset,
                        });
                        ctx.ui.window.capture_pointer_with_cursor(
                            self.view.flow().plot_canvas_box(),
                            Cursor::Grabbing,
                        );
                        self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                        if self.flow_hover_local.take().is_some() {
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        }
                    }
                }
                ViewAction::FlowPointerUp => {
                    if matches!(self.drag_state, Some(DragState::Pan { .. })) {
                        self.drag_state = None;
                        ctx.ui
                            .window
                            .release_pointer(self.view.flow().plot_canvas_box());
                        if self.flow_hover_local.is_some() || self.last_flow_hover_bar.is_some() {
                            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        }
                    }
                }
                ViewAction::FlowWheel {
                    position,
                    delta_x,
                    delta_y,
                } => {
                    if let Some(proj) = &self.projection {
                        self.pinned_highlight_bar = None;
                        let delta = if delta_y.abs() >= delta_x.abs() {
                            delta_y
                        } else {
                            delta_x
                        };
                        if delta.abs() > 1e-4 {
                            let factor = if delta < 0.0 { 1.0 / 1.15 } else { 1.15 };
                            let plot = crate::scene::make_plot_rect(
                                self.last_flow_plot_size.width.value(),
                                self.last_flow_plot_size.height.value(),
                            );
                            let local_x = self
                                .view
                                .flow()
                                .to_canvas_local(ctx.ui.window, position)
                                .map_or(plot.x + plot.width * 0.5, |(x, _)| x);
                            if self.viewport.zoom_at(
                                local_x,
                                plot.x,
                                plot.width,
                                proj.bars.len(),
                                factor,
                            ) {
                                self.pending_dirty.insert(DirtyFlags::KPI_WINDOW);
                                self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                                if self.flow_hover_local.is_some() {
                                    self.flow_hover_local =
                                        self.view.flow().to_canvas_local(ctx.ui.window, position);
                                    self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                                    self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                                } else if self.last_flow_hover_bar.is_some() {
                                    self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                                    self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                                }
                            }
                        }
                    }
                }
                ViewAction::FlowXAxisPointerDown {
                    position,
                    click_count,
                } => {
                    if let Some(proj) = &self.projection {
                        self.pinned_highlight_bar = None;
                        self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                        if click_count >= 2 {
                            self.viewport
                                .reset_to_preset(self.config.window, &proj.bars);
                            self.pending_dirty.insert(DirtyFlags::KPI_WINDOW);
                            self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                            if self.flow_hover_local.is_some() || self.last_flow_hover_bar.is_some()
                            {
                                self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                            }
                        } else {
                            self.drag_state = Some(DragState::XAxisZoom {
                                start_screen_x: position.x.value(),
                                start_visible_bars: self.viewport.visible_bars,
                            });
                            ctx.ui.window.capture_pointer_with_cursor(
                                self.view.flow().x_axis_row(),
                                Cursor::ResizeEw,
                            );
                            if self.flow_hover_local.take().is_some() {
                                self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                            }
                        }
                    }
                }
                ViewAction::FlowXAxisPointerMove(position) => {
                    if let Some(DragState::XAxisZoom {
                        start_screen_x,
                        start_visible_bars,
                    }) = self.drag_state
                    {
                        let len = self.projection.as_ref().map_or(0, |p| p.bars.len());
                        let plot = crate::scene::make_plot_rect(
                            self.last_flow_plot_size.width.value(),
                            self.last_flow_plot_size.height.value(),
                        );
                        if self.viewport.zoom_from_xaxis_drag(
                            start_visible_bars,
                            start_screen_x,
                            position.x.value(),
                            plot.width,
                            len,
                        ) {
                            self.pending_dirty.insert(DirtyFlags::KPI_WINDOW);
                            self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        }
                    }
                }
                ViewAction::FlowXAxisPointerUp => {
                    if matches!(self.drag_state, Some(DragState::XAxisZoom { .. })) {
                        self.drag_state = None;
                        ctx.ui.window.release_pointer(self.view.flow().x_axis_row());
                    }
                }
                ViewAction::IssuersSubtab(idx) => {
                    let (_, pane_h) = self.last_pane_size;
                    self.view
                        .issuers_mut()
                        .set_subtab(ctx.ui.window, idx, &ctx.ui.theme, pane_h);
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                    if idx == 1 {
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                    } else {
                        self.issuers_hover_local = None;
                        self.last_issuers_hover_cursor = None;
                        self.last_issuers_hover_y_q = None;
                        self.last_issuers_hover_day = None;
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                    }
                }
                ViewAction::IssuersSort(col) => {
                    if self.config.issuer_sort.column == col {
                        self.config.issuer_sort.descending = !self.config.issuer_sort.descending;
                    } else {
                        self.config.issuer_sort.column = col;
                        self.config.issuer_sort.descending =
                            col != crate::config::IssuerSortColumn::Ticker;
                    }
                    ctx.mark_config_dirty();
                    self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                }
                ViewAction::FocusIssuerInFlow(ticker_idx) => {
                    if let Some(matrix) = self.current_matrix()
                        && let Some(ticker) = matrix.tickers.get(ticker_idx)
                    {
                        self.release_active_drag(ctx);
                        if matrix.ticker_count() > 1 {
                            self.config.selected_funds = vec![ticker.clone()];
                        } else {
                            self.config.selected_funds.clear();
                        }
                        self.config.view = EtfView::Flow;
                        self.pinned_highlight_bar = None;
                        self.flow_hover_local = None;
                        self.last_flow_hover_cursor = None;
                        self.last_flow_hover_y_q = None;
                        self.last_flow_hover_bar = None;
                        self.issuers_hover_local = None;
                        self.last_issuers_hover_cursor = None;
                        self.last_issuers_hover_y_q = None;
                        self.last_issuers_hover_day = None;
                        ctx.mark_config_dirty();
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                        self.pending_dirty.insert(DirtyFlags::PROJECTION);
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    }
                }
                ViewAction::IssuersScrollDelta(delta_y) => {
                    if self.view.issuers_mut().scroll_by(
                        ctx.ui.window,
                        delta_y,
                        self.last_pane_size.1,
                    ) {
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_SCROLL);
                    }
                }
                ViewAction::IssuersScrollTo(next_y) => {
                    if self.view.issuers_mut().set_scroll_y(
                        ctx.ui.window,
                        next_y,
                        self.last_pane_size.1,
                    ) {
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_SCROLL);
                    }
                }
                ViewAction::IssuersTableViewportResized { height } => {
                    if height.is_finite()
                        && height > 1.0
                        && (height - self.last_issuers_table_vp_h).abs() > 0.5
                    {
                        self.last_issuers_table_vp_h = height;
                        if self.config.view == EtfView::Issuers {
                            self.pending_dirty.insert(DirtyFlags::ISSUERS_SCROLL);
                        }
                    }
                }
                ViewAction::IssuersPlotPointerMove(screen_pos) => {
                    if self.current_asset_has_data()
                        && let Some(local) = self
                            .view
                            .issuers()
                            .to_canvas_local(ctx.ui.window, screen_pos)
                    {
                        let (lx, ly) = local;
                        let same_day_follow = !self.pending_dirty.intersects(
                            DirtyFlags::PROJECTION
                                | DirtyFlags::ISSUERS_BASE
                                | DirtyFlags::ISSUERS_HOVER,
                        ) && self.view.issuers().is_hover_card_visible()
                            && ly.is_finite()
                            && self.last_issuers_base.as_ref().is_some_and(|base| {
                                let day_count = base.day_end.saturating_sub(base.day_start);
                                day_count > 0
                                    && base.proj.x_to_index(lx, day_count).is_some_and(|rel_idx| {
                                        let day_idx = base.day_start + rel_idx;
                                        self.last_issuers_hover_day == Some(day_idx)
                                    })
                            });
                        if same_day_follow && let Some(base) = &self.last_issuers_base {
                            let (cx, cy) = crate::scene::clamp_plot_cursor(base.plot, lx, ly);
                            if !self
                                .pending_dirty
                                .contains(DirtyFlags::ISSUERS_HOVER_CURSOR)
                                && let Some((px, py)) = self.last_issuers_hover_cursor
                                && (cx - px).abs() < 0.5
                                && (cy - py).abs() < 0.5
                            {
                                continue;
                            }
                            self.issuers_hover_local = Some(local);
                            self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER_CURSOR);
                        } else if self.issuers_hover_local != Some(local) {
                            self.issuers_hover_local = Some(local);
                            self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                            self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                        }
                    }
                }
                ViewAction::IssuersPlotPointerLeave => {
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                    if self.issuers_hover_local.take().is_some() {
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                    }
                }
                ViewAction::LedgerScrollDelta {
                    delta_x,
                    delta_y,
                    shift,
                } => {
                    let pane_size = self.last_pane_size;
                    if let Some(ledger) = self.view.ledger_mut() {
                        let (xc, yc) =
                            ledger.scroll_by(ctx.ui.window, delta_x, delta_y, shift, pane_size);
                        if xc {
                            self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                            self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                        } else if yc {
                            self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                        }
                    }
                }
                ViewAction::LedgerScrollYTo(next_y) => {
                    let pane_size = self.last_pane_size;
                    if let Some(ledger) = self.view.ledger_mut()
                        && ledger.set_scroll_y(ctx.ui.window, next_y, pane_size)
                    {
                        self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                    }
                }
                ViewAction::LedgerScrollXTo(next_x) => {
                    let pane_size = self.last_pane_size;
                    if let Some(ledger) = self.view.ledger_mut()
                        && ledger.set_scroll_x(ctx.ui.window, next_x, pane_size)
                    {
                        self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                    }
                }
                ViewAction::LedgerViewportResized { width, height } => {
                    if width.is_finite()
                        && height.is_finite()
                        && width > 1.0
                        && height > 1.0
                        && ((width - self.last_ledger_viewport_size.0).abs() > 0.5
                            || (height - self.last_ledger_viewport_size.1).abs() > 0.5)
                    {
                        self.last_ledger_viewport_size = (width, height);
                        if self.config.view == EtfView::Ledger {
                            self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                            self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                        }
                    }
                }
                ViewAction::JumpToLedgerBar(bar_idx) => {
                    let len = self.projection.as_ref().map_or(0, |p| p.bars.len());
                    if len > 0 {
                        self.release_active_drag(ctx);
                        self.config.view = EtfView::Flow;
                        self.viewport.center_on_bar(bar_idx, len);
                        self.pinned_highlight_bar = Some(bar_idx.min(len - 1));
                        self.flow_hover_local = None;
                        self.last_flow_hover_cursor = None;
                        self.last_flow_hover_y_q = None;
                        self.last_flow_hover_bar = None;
                        ctx.mark_config_dirty();
                        self.pending_dirty.remove(
                            DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR,
                        );
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        self.pending_dirty.insert(DirtyFlags::KPI);
                        self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                        self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                    }
                }
            }
        }
        self.actions_scratch = actions;
    }

    fn flow_visible_range(&self, proj: &EtfProjection) -> VisibleRange {
        if !self.pending_dirty.contains(DirtyFlags::FLOW_BASE)
            && let Some(base) = &self.last_flow_base
            && base.visible.end > base.visible.start
        {
            return base.visible;
        }
        let plot = crate::scene::make_plot_rect(
            self.last_flow_plot_size.width.value(),
            self.last_flow_plot_size.height.value(),
        );
        self.viewport
            .x_projection(proj.bars.len(), plot.x, plot.width)
            .visible_range(proj.bars.len())
    }

    fn active_day_range(&self, proj: &EtfProjection) -> (usize, usize) {
        if proj.bars.is_empty() {
            return (0, 0);
        }
        let range = if self.config.view == EtfView::Flow || self.viewport.custom_zoom {
            self.flow_visible_range(proj)
        } else {
            window_preset_bar_range(self.config.window, &proj.bars)
        };
        if range.end <= range.start {
            return (0, 0);
        }
        let start_day = proj.bars[range.start].start_day;
        let end_day = proj.bars[range.end - 1].end_day;
        (start_day, end_day)
    }

    fn flush_dirty(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_dirty.is_empty() {
            return;
        }

        if self.pending_dirty.contains(DirtyFlags::STATUS) {
            let (status, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(status, has_content);
            self.pending_dirty.remove(DirtyFlags::STATUS);
        }

        if self.pending_dirty.contains(DirtyFlags::PROJECTION) {
            self.rebuild_projection();
            if let Some(proj) = &self.projection {
                self.viewport.clamp(proj.bars.len());
            }
            self.pending_dirty.insert(DirtyFlags::KPI);
            self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
            self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
            self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
            self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
            self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
            self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
            self.pending_dirty.remove(DirtyFlags::PROJECTION);
            self.pending_dirty
                .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
        }

        let (pane_w, pane_h) = self.last_pane_size;
        let has_any = self.has_any_data();
        let has_asset = self.current_asset_has_data();
        let active_view = self.config.view;

        if self.pending_dirty.contains(DirtyFlags::CONTROLS) {
            let tickers: Arc<[SmolStr]> = self
                .current_matrix()
                .map_or_else(|| Arc::from([]), |m| Arc::clone(&m.tickers));
            self.view.sync_toolbar(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                ToolbarSyncState {
                    asset: self.config.asset,
                    view: active_view,
                    tickers: &tickers,
                    selected_funds: &self.config.selected_funds,
                    granularity: self.config.granularity,
                    window: self.config.window,
                    bar_mode: self.config.bar_mode,
                    show_cumulative: self.config.show_cumulative,
                    ma_period: self.config.ma_period,
                    disabled: !has_any,
                    pane_w,
                },
            );
            if has_any {
                if has_asset && active_view == EtfView::Ledger {
                    self.view.ensure_ledger(&mut ctx.ui, &ctx.host.language);
                }
                self.view.set_active_view_stack(
                    ctx.ui.window,
                    &ctx.ui.theme,
                    has_asset,
                    active_view,
                );
                if active_view == EtfView::Issuers {
                    self.view
                        .issuers_mut()
                        .sync_responsive(ctx.ui.window, &ctx.ui.theme, pane_h);
                }
            } else {
                self.view.hide_all_content(ctx.ui.window, &ctx.ui.theme);
            }
            self.pending_dirty.remove(DirtyFlags::CONTROLS);
        }

        if !has_any || !has_asset {
            self.last_flow_base = None;
            self.last_issuers_base = None;
            self.last_flow_hover_cursor = None;
            self.last_flow_hover_y_q = None;
            self.last_flow_hover_bar = None;
            self.last_issuers_hover_cursor = None;
            self.last_issuers_hover_y_q = None;
            self.last_issuers_hover_day = None;
            if has_any && !has_asset {
                self.view
                    .flow_mut()
                    .clear_surface(ctx.ui.window, &ctx.ui.theme);
                self.view
                    .issuers_mut()
                    .clear_chart_surface(ctx.ui.window, &ctx.ui.theme);
            }
            self.pending_dirty.remove(DirtyFlags::KPI);
            self.pending_dirty.remove(DirtyFlags::KPI_WINDOW);
            self.pending_dirty.remove(DirtyFlags::FLOW_BASE);
            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER);
            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
            self.pending_dirty.remove(DirtyFlags::ISSUERS_BASE);
            self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER);
            self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
            self.pending_dirty.remove(DirtyFlags::ISSUERS_TABLE);
            self.pending_dirty.remove(DirtyFlags::ISSUERS_SCROLL);
            self.pending_dirty.remove(DirtyFlags::LEDGER_HEADER_SUMMARY);
            self.pending_dirty.remove(DirtyFlags::LEDGER_ROWS);
            return;
        }

        let Some(matrix) = self.current_matrix() else {
            return;
        };
        if self.projection.is_none() {
            self.rebuild_projection();
        }
        let Some(proj) = self.projection.as_ref() else {
            return;
        };

        if active_view == EtfView::Flow && self.pending_dirty.contains(DirtyFlags::FLOW_BASE) {
            let plot_size = self
                .view
                .flow()
                .measure_plot_size(ctx.ui.window)
                .unwrap_or_else(|| {
                    self.view
                        .flow()
                        .estimate_plot_size(ctx.ui.window, self.config.show_cumulative)
                });
            self.last_flow_plot_size = plot_size;
            let eff_ma = if self.config.granularity == EtfGranularity::Daily {
                self.config.ma_period
            } else {
                EtfMaPeriod::Off
            };
            let mut base = crate::scene::build_flow_base_scene(
                FlowBaseSceneInput {
                    matrix: &matrix,
                    proj,
                    viewport: &self.viewport,
                    bar_mode: self.config.bar_mode,
                    show_cumulative: self.config.show_cumulative,
                    ma_period: eff_ma,
                    canvas_w: plot_size.width.value(),
                    canvas_h: plot_size.height.value(),
                    theme: &ctx.ui.theme,
                    lang: &ctx.host.language,
                },
                &mut self.scratch,
            );
            self.flow_base_builds = self.flow_base_builds.wrapping_add(1);
            FLOW_BASE_BUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
            let show_jump = !self.viewport.is_following_latest();
            self.view.flow_mut().sync_base_scene(
                ctx.ui.window,
                &ctx.ui.theme,
                &mut base,
                plot_size.width.value(),
                plot_size.height.value(),
                show_jump,
            );
            self.last_flow_base = Some(Box::new(base));
            self.last_flow_hover_cursor = None;
            self.last_flow_hover_y_q = None;
            self.last_flow_hover_bar = None;
            self.pending_dirty.remove(DirtyFlags::FLOW_BASE);
            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
            if self.flow_hover_local.is_some() || self.pinned_highlight_bar.is_some() {
                self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
            }
        }

        if self.pending_dirty.contains(DirtyFlags::KPI) {
            let win_range = if active_view == EtfView::Flow || self.viewport.custom_zoom {
                self.flow_visible_range(proj)
            } else {
                window_preset_bar_range(self.config.window, &proj.bars)
            };
            let window_summary = proj.window_summary(win_range);
            let updated_at_ms = self.snapshot.as_ref().map_or(0, |s| s.timestamp);
            self.view.sync_kpi_strip(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                KpiSyncState {
                    proj,
                    window_summary,
                    updated_at_ms,
                    time_zone: self.last_time_zone,
                    pane_w,
                    pane_h,
                },
            );
            self.pending_dirty.remove(DirtyFlags::KPI);
            self.pending_dirty.remove(DirtyFlags::KPI_WINDOW);
        } else if self.pending_dirty.contains(DirtyFlags::KPI_WINDOW) {
            let win_range = if active_view == EtfView::Flow || self.viewport.custom_zoom {
                self.flow_visible_range(proj)
            } else {
                window_preset_bar_range(self.config.window, &proj.bars)
            };
            let window_summary = proj.window_summary(win_range);
            self.view.sync_kpi_window_card(
                ctx.ui.window,
                &ctx.ui.theme,
                &ctx.host.language,
                window_summary,
            );
            self.pending_dirty.remove(DirtyFlags::KPI_WINDOW);
        }

        match active_view {
            EtfView::Flow => {
                if self.pending_dirty.contains(DirtyFlags::FLOW_HOVER) {
                    if let Some(base) = &self.last_flow_base {
                        let canvas_w = self.last_flow_plot_size.width.value();
                        let canvas_h = self.last_flow_plot_size.height.value();
                        let cached_bd =
                            self.cached_bar_breakdown
                                .as_deref()
                                .and_then(|&(rev, idx, bd)| {
                                    (rev == self.projection_rev).then_some((idx, bd))
                                });
                        let hover = crate::scene::evaluate_flow_hover_with_cached_breakdown(
                            FlowHoverInput {
                                matrix: &matrix,
                                proj,
                                base,
                                local_pos: self.flow_hover_local,
                                pinned_bar: self.pinned_highlight_bar,
                                theme: &ctx.ui.theme,
                                lang: &ctx.host.language,
                            },
                            cached_bd,
                        );
                        if let Some(frame) = &hover {
                            if let Some(bd) = frame.card.and_then(|c| c.breakdown) {
                                self.cached_bar_breakdown =
                                    Some(Box::new((self.projection_rev, frame.bar_index, bd)));
                            }
                            if frame.show_crosshair {
                                self.last_flow_hover_cursor =
                                    Some((frame.cursor_x, frame.cursor_y));
                                self.last_flow_hover_y_q = Some(frame.crosshair_y.round() as i32);
                            } else {
                                self.last_flow_hover_cursor = None;
                                self.last_flow_hover_y_q = None;
                            }
                            self.last_flow_hover_bar =
                                Some((frame.bar_index, frame.show_crosshair));
                        } else {
                            self.last_flow_hover_cursor = None;
                            self.last_flow_hover_y_q = None;
                            self.last_flow_hover_bar = None;
                        }
                        self.view.flow_mut().sync_hover_frame(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            &ctx.host.language,
                            FlowHoverSyncArgs {
                                matrix: Some(&matrix),
                                granularity: self.config.granularity,
                                bars: &proj.bars,
                                hover,
                                canvas_w,
                                canvas_h,
                            },
                        );
                        self.flow_hover_updates = self.flow_hover_updates.wrapping_add(1);
                        FLOW_HOVER_UPDATE_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
                    }
                    self.pending_dirty.remove(DirtyFlags::FLOW_HOVER);
                    self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                } else if self.pending_dirty.contains(DirtyFlags::FLOW_HOVER_CURSOR) {
                    if let (Some(base), Some((lx, ly))) =
                        (&self.last_flow_base, self.flow_hover_local)
                        && ly.is_finite()
                    {
                        let (cx, cy) = crate::scene::clamp_plot_cursor(base.plot, lx, ly);
                        let canvas_h = self.last_flow_plot_size.height.value();
                        let y_q = cy.round() as i32;
                        let y_changed = self.last_flow_hover_y_q != Some(y_q);
                        let (crosshair_y, left_pill, right_pill) = if y_changed {
                            if let Some((chy, lp, rp)) =
                                crate::scene::evaluate_flow_hover_pills(base, cy, &ctx.ui.theme)
                            {
                                self.last_flow_hover_y_q = Some(y_q);
                                (chy, lp, rp)
                            } else {
                                (cy, None, None)
                            }
                        } else {
                            (cy, None, None)
                        };
                        self.last_flow_hover_cursor = Some((cx, cy));
                        self.view.flow_mut().move_hover_cursor(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            cx,
                            crosshair_y,
                            y_changed,
                            left_pill.as_ref(),
                            right_pill.as_ref(),
                            canvas_h,
                        );
                    }
                    self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                }
            }
            EtfView::Issuers => {
                self.view
                    .issuers_mut()
                    .sync_responsive(ctx.ui.window, &ctx.ui.theme, pane_h);
                let (day_start, day_end) = self.active_day_range(proj);
                let chart_visible = pane_h >= ISSUERS_SUBTAB_BREAKPOINT_H_PX
                    || self.view.issuers().active_subtab() == 1;
                let table_visible = pane_h >= ISSUERS_SUBTAB_BREAKPOINT_H_PX
                    || self.view.issuers().active_subtab() == 0;

                if chart_visible && self.pending_dirty.contains(DirtyFlags::ISSUERS_BASE) {
                    let plot_size = self
                        .view
                        .issuers()
                        .measure_plot_size(ctx.ui.window)
                        .unwrap_or_else(|| self.view.issuers().estimate_plot_size(ctx.ui.window));
                    self.last_issuers_plot_size = plot_size;
                    let mut base = crate::scene::build_issuers_base_scene(
                        IssuersBaseSceneInput {
                            matrix: &matrix,
                            proj,
                            day_start,
                            day_end,
                            canvas_w: plot_size.width.value(),
                            canvas_h: plot_size.height.value(),
                            theme: &ctx.ui.theme,
                            lang: &ctx.host.language,
                        },
                        &mut self.scratch,
                    );
                    self.issuers_base_builds = self.issuers_base_builds.wrapping_add(1);
                    ISSUERS_BASE_BUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
                    self.view.issuers_mut().sync_base_scene(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        &mut base,
                        plot_size.width.value(),
                        plot_size.height.value(),
                    );
                    self.last_issuers_base = Some(Box::new(base));
                    self.last_issuers_hover_cursor = None;
                    self.last_issuers_hover_y_q = None;
                    self.last_issuers_hover_day = None;
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_BASE);
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                    if self.issuers_hover_local.is_some() {
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                    }
                }

                if chart_visible && self.pending_dirty.contains(DirtyFlags::ISSUERS_HOVER) {
                    if let Some(base) = &self.last_issuers_base {
                        let canvas_w = self.last_issuers_plot_size.width.value();
                        let canvas_h = self.last_issuers_plot_size.height.value();
                        let hover = self.issuers_hover_local.and_then(|(lx, ly)| {
                            crate::scene::evaluate_issuers_hover(IssuersHoverInput {
                                matrix: &matrix,
                                proj,
                                base,
                                local_x: lx,
                                local_y: ly,
                                theme: &ctx.ui.theme,
                            })
                        });
                        if let Some(frame) = &hover {
                            self.last_issuers_hover_cursor = Some((frame.cursor_x, frame.cursor_y));
                            self.last_issuers_hover_y_q = Some(frame.crosshair_y.round() as i32);
                            self.last_issuers_hover_day = Some(frame.day_index);
                        } else {
                            self.last_issuers_hover_cursor = None;
                            self.last_issuers_hover_y_q = None;
                            self.last_issuers_hover_day = None;
                        }
                        self.view.issuers_mut().sync_hover_frame(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            Some(&matrix),
                            hover,
                            canvas_w,
                            canvas_h,
                        );
                    }
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER);
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                } else if chart_visible
                    && self
                        .pending_dirty
                        .contains(DirtyFlags::ISSUERS_HOVER_CURSOR)
                {
                    if let (Some(base), Some((lx, ly))) =
                        (&self.last_issuers_base, self.issuers_hover_local)
                        && ly.is_finite()
                    {
                        let (cx, cy) = crate::scene::clamp_plot_cursor(base.plot, lx, ly);
                        let canvas_h = self.last_issuers_plot_size.height.value();
                        let y_q = cy.round() as i32;
                        let y_changed = self.last_issuers_hover_y_q != Some(y_q);
                        let (crosshair_y, right_pill) = if y_changed {
                            if let Some((chy, rp)) =
                                crate::scene::evaluate_issuers_hover_pill(base, cy)
                            {
                                self.last_issuers_hover_y_q = Some(y_q);
                                (chy, Some(rp))
                            } else {
                                (cy, None)
                            }
                        } else {
                            (cy, None)
                        };
                        self.last_issuers_hover_cursor = Some((cx, cy));
                        self.view.issuers_mut().move_hover_cursor(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            cx,
                            crosshair_y,
                            y_changed,
                            right_pill.as_ref(),
                            canvas_h,
                        );
                    }
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                } else if !chart_visible {
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                }

                if table_visible && self.pending_dirty.contains(DirtyFlags::ISSUERS_TABLE) {
                    build_issuer_rows(
                        &matrix,
                        proj,
                        day_start,
                        day_end,
                        self.config.issuer_sort,
                        &mut self.issuer_rows_scratch,
                    );
                    self.issuers_rows_epoch = self.issuers_rows_epoch.wrapping_add(1).max(1);
                    self.view.issuers_mut().sync_table(
                        &mut ctx.ui,
                        &matrix,
                        &self.issuer_rows_scratch,
                        self.config.issuer_sort,
                        pane_w,
                        pane_h,
                        self.issuers_rows_epoch,
                    );
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_TABLE);
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_SCROLL);
                } else if table_visible && self.pending_dirty.contains(DirtyFlags::ISSUERS_SCROLL) {
                    self.view.issuers_mut().sync_table_rows(
                        &mut ctx.ui,
                        &matrix,
                        &self.issuer_rows_scratch,
                        pane_w,
                        pane_h,
                        self.issuers_rows_epoch,
                    );
                    self.pending_dirty.remove(DirtyFlags::ISSUERS_SCROLL);
                }
            }
            EtfView::Ledger => {
                let need_header = self
                    .pending_dirty
                    .contains(DirtyFlags::LEDGER_HEADER_SUMMARY);
                let need_rows = self.pending_dirty.contains(DirtyFlags::LEDGER_ROWS);
                if need_header || need_rows {
                    let was_unmounted = self.view.ledger().is_none();
                    if was_unmounted {
                        self.view.ensure_ledger(&mut ctx.ui, &ctx.host.language);
                        self.view.set_active_view_stack(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            has_asset,
                            active_view,
                        );
                    }
                    let summary_key = (self.projection_rev, self.config.window);
                    if self.ledger_summary_key != Some(summary_key) {
                        let sum_range = window_preset_bar_range(self.config.window, &proj.bars);
                        compute_ledger_summary(
                            &matrix,
                            proj,
                            sum_range.start,
                            sum_range.end,
                            &mut self.ledger_summary_scratch,
                        );
                        self.ledger_summary_key = Some(summary_key);
                        self.ledger_data_epoch = self.ledger_data_epoch.wrapping_add(1).max(1);
                    }
                    let data_epoch = self.ledger_data_epoch;
                    if need_header || was_unmounted {
                        self.view
                            .ensure_ledger(&mut ctx.ui, &ctx.host.language)
                            .sync_header_and_summary(
                                &mut ctx.ui,
                                &ctx.host.language,
                                LedgerHeaderSyncArgs {
                                    matrix: &matrix,
                                    proj,
                                    summary: &self.ledger_summary_scratch,
                                    pane_w,
                                    pane_h,
                                    data_epoch,
                                },
                            );
                        self.pending_dirty.remove(DirtyFlags::LEDGER_HEADER_SUMMARY);
                    }
                    if need_rows || was_unmounted {
                        self.view
                            .ensure_ledger(&mut ctx.ui, &ctx.host.language)
                            .sync_rows(
                                &mut ctx.ui,
                                LedgerRowsSyncArgs {
                                    matrix: &matrix,
                                    proj,
                                    summary: &self.ledger_summary_scratch,
                                    pane_w,
                                    pane_h,
                                    data_epoch,
                                },
                            );
                        self.ledger_full_rebuilds = self.ledger_full_rebuilds.wrapping_add(1);
                        LEDGER_FULL_REBUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));
                        self.pending_dirty.remove(DirtyFlags::LEDGER_ROWS);
                    }
                }
            }
        }
    }
}

impl Widget for CryptoEtfWidget {
    type Config = CryptoEtfConfig;
    type Warm = EtfWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.crypto_etf"),
        "widget.names.crypto_etf",
        WidgetCategory::Macro,
        IconName::Activity,
        CryptoEtfConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.crypto_etf")
    .with_min_size(320.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let last_account_gen = ctx.host.account.generation();
        let last_language = ctx.host.language.current();
        let last_market_scheme = ctx.ui.theme.config.market_scheme;
        let last_time_zone = ctx.host.current_time_zone(ctx.reactive);

        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));
        let view = EtfShellView::mount(
            init.header_slot,
            init.body_slot,
            &mut ctx.ui,
            &ctx.host.language,
            actions,
            ctx.host.dispatcher.clone(),
        );
        let last_pane_size = view.measure_pane_size(ctx.ui.window);
        let matching_warm = init
            .warm
            .filter(|warm| account_id.as_ref() == Some(&warm.account_id));
        let (mut config, warm_snapshot, viewport, viewport_initialized) = match matching_warm {
            Some(warm) => (warm.config, Some(warm.snapshot), warm.viewport, true),
            None => (init.config, None, EtfViewport::default(), false),
        };
        if let Some(snap) = &warm_snapshot {
            let mat = snap.matrix(config.asset);
            config.sanitize_for_asset(&mat);
        }
        let last_flow_plot_size = view
            .flow()
            .estimate_plot_size(ctx.ui.window, config.show_cumulative);
        let last_issuers_plot_size = view.issuers().estimate_plot_size(ctx.ui.window);

        let mut widget = Self {
            header_slot: init.header_slot,
            body_slot: init.body_slot,
            view,
            data_source: None,
            service: None,
            account_id,
            last_account_gen,
            last_language,
            last_market_scheme,
            last_time_zone,
            last_pane_size,
            last_flow_plot_size,
            last_issuers_plot_size,
            last_ledger_viewport_size: (0.0, 0.0),
            last_issuers_table_vp_h: 0.0,
            config,
            snapshot: warm_snapshot,
            projection: None,
            viewport,
            viewport_initialized,
            scratch: EtfSceneScratch::default(),
            last_flow_base: None,
            last_issuers_base: None,
            issuer_rows_scratch: Vec::with_capacity(32),
            ledger_summary_scratch: LedgerSummaryStats::default(),
            projection_rev: 0,
            issuers_rows_epoch: 0,
            ledger_data_epoch: 0,
            ledger_summary_key: None,
            flow_hover_local: None,
            pinned_highlight_bar: None,
            last_flow_hover_cursor: None,
            last_flow_hover_y_q: None,
            last_flow_hover_bar: None,
            cached_bar_breakdown: None,
            issuers_hover_local: None,
            last_issuers_hover_cursor: None,
            last_issuers_hover_y_q: None,
            last_issuers_hover_day: None,
            drag_state: None,
            subscribed: false,
            error: None,
            pending_dirty: DirtyFlags::all(),
            actions_scratch: Vec::with_capacity(24),
            flow_base_builds: 0,
            flow_hover_updates: 0,
            issuers_base_builds: 0,
            ledger_full_rebuilds: 0,
        };

        widget.start_for_current_account(ctx);
        widget.flush_dirty(ctx);
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let account_gen = ctx.host.account.generation();
        if account_gen != self.last_account_gen {
            self.last_account_gen = account_gen;
            let next_account = ctx.host.account.current();
            if next_account != self.account_id {
                self.account_id = next_account;
                self.snapshot = None;
                self.projection = None;
                self.start_for_current_account(ctx);
            }
        }

        if self.data_source.is_none() && self.account_id.is_some() && self.ensure_service(ctx) {
            self.start_for_current_account(ctx);
        }

        let current_lang = ctx.host.language.current();
        let current_scheme = ctx.ui.theme.config.market_scheme;
        if current_lang != self.last_language || current_scheme != self.last_market_scheme {
            self.on_theme_or_locale(ctx);
        }

        let tz = ctx.host.current_time_zone(ctx.reactive);
        if tz != self.last_time_zone {
            self.last_time_zone = tz;
            self.pending_dirty.insert(DirtyFlags::KPI);
        }

        self.drain_service_events(ctx);
        self.handle_actions(ctx);

        let pane_size = self.view.measure_pane_size(ctx.ui.window);
        if (pane_size.0 - self.last_pane_size.0).abs() > 0.5
            || (pane_size.1 - self.last_pane_size.1).abs() > 0.5
        {
            let prev = self.last_pane_size;
            self.last_pane_size = pane_size;
            let crossed_toolbar = (prev.0 < ASSET_SELECT_BREAKPOINT_W_PX)
                != (pane_size.0 < ASSET_SELECT_BREAKPOINT_W_PX)
                || (prev.0 < GRANULARITY_SELECT_BREAKPOINT_W_PX)
                    != (pane_size.0 < GRANULARITY_SELECT_BREAKPOINT_W_PX);
            let crossed_kpi = (prev.0 < KPI_WRAP_BREAKPOINT_W_PX)
                != (pane_size.0 < KPI_WRAP_BREAKPOINT_W_PX)
                || (prev.1 < SHORT_KPI_BREAKPOINT_H_PX)
                    != (pane_size.1 < SHORT_KPI_BREAKPOINT_H_PX);
            if crossed_toolbar {
                self.pending_dirty.insert(DirtyFlags::CONTROLS);
            }
            if crossed_kpi {
                self.pending_dirty.insert(DirtyFlags::KPI);
            }
            if self.has_any_data() {
                self.pending_dirty
                    .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
                self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
                if (prev.1 < LEDGER_SUMMARY_COLLAPSE_H_PX)
                    != (pane_size.1 < LEDGER_SUMMARY_COLLAPSE_H_PX)
                    || (pane_size.0 - prev.0).abs() > 0.5
                {
                    self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                }
                self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                if (prev.1 < ISSUERS_SUBTAB_BREAKPOINT_H_PX)
                    != (pane_size.1 < ISSUERS_SUBTAB_BREAKPOINT_H_PX)
                    && self.config.view == EtfView::Issuers
                {
                    self.view.issuers_mut().sync_responsive(
                        ctx.ui.window,
                        &ctx.ui.theme,
                        pane_size.1,
                    );
                }
            }
        }

        if self.current_asset_has_data() {
            match self.config.view {
                EtfView::Flow => {
                    if let Some(actual) = self.view.flow().measure_plot_size(ctx.ui.window) {
                        let dw =
                            (actual.width.value() - self.last_flow_plot_size.width.value()).abs();
                        let dh =
                            (actual.height.value() - self.last_flow_plot_size.height.value()).abs();
                        if dw > 0.5 || dh > 0.5 {
                            self.last_flow_plot_size = actual;
                            self.pending_dirty.remove(DirtyFlags::FLOW_HOVER_CURSOR);
                            self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
                            self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
                        }
                    }
                }
                EtfView::Issuers => {
                    if let Some(actual) = self.view.issuers().measure_plot_size(ctx.ui.window) {
                        let dw = (actual.width.value() - self.last_issuers_plot_size.width.value())
                            .abs();
                        let dh = (actual.height.value()
                            - self.last_issuers_plot_size.height.value())
                        .abs();
                        if dw > 0.5 || dh > 0.5 {
                            self.last_issuers_plot_size = actual;
                            self.pending_dirty.remove(DirtyFlags::ISSUERS_HOVER_CURSOR);
                            self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
                            self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
                        }
                    }
                    if let Some(vp_h) = self
                        .view
                        .issuers()
                        .measure_table_viewport_height(ctx.ui.window)
                        && (vp_h - self.last_issuers_table_vp_h).abs() > 0.5
                    {
                        self.last_issuers_table_vp_h = vp_h;
                        self.pending_dirty.insert(DirtyFlags::ISSUERS_SCROLL);
                    }
                }
                EtfView::Ledger => {
                    if let Some(ledger) = self.view.ledger()
                        && let Some((vp_w, vp_h)) = ledger.measure_viewport_size(ctx.ui.window)
                        && ((vp_w - self.last_ledger_viewport_size.0).abs() > 0.5
                            || (vp_h - self.last_ledger_viewport_size.1).abs() > 0.5)
                    {
                        self.last_ledger_viewport_size = (vp_w, vp_h);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
                        self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
                    }
                }
            }
        }

        self.flush_dirty(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.start_for_current_account(ctx);
        self.flush_dirty(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_language = ctx.host.language.current();
        self.last_market_scheme = ctx.ui.theme.config.market_scheme;
        self.last_time_zone = ctx.host.current_time_zone(ctx.reactive);
        let tickers: Arc<[SmolStr]> = self
            .current_matrix()
            .map_or_else(|| Arc::from([]), |m| Arc::clone(&m.tickers));
        let pane_w = self.last_pane_size.0;
        let has_any = self.has_any_data();
        self.view.apply_theme_or_locale(
            &mut ctx.ui,
            &ctx.host.language,
            ToolbarSyncState {
                asset: self.config.asset,
                view: self.config.view,
                tickers: &tickers,
                selected_funds: &self.config.selected_funds,
                granularity: self.config.granularity,
                window: self.config.window,
                bar_mode: self.config.bar_mode,
                show_cumulative: self.config.show_cumulative,
                ma_period: self.config.ma_period,
                disabled: !has_any,
                pane_w,
            },
        );
        self.ledger_data_epoch = self.ledger_data_epoch.wrapping_add(1).max(1);
        self.pending_dirty
            .remove(DirtyFlags::FLOW_HOVER_CURSOR | DirtyFlags::ISSUERS_HOVER_CURSOR);
        self.pending_dirty.insert(DirtyFlags::STATUS);
        self.pending_dirty.insert(DirtyFlags::KPI);
        self.pending_dirty.insert(DirtyFlags::FLOW_BASE);
        self.pending_dirty.insert(DirtyFlags::FLOW_HOVER);
        self.pending_dirty.insert(DirtyFlags::ISSUERS_BASE);
        self.pending_dirty.insert(DirtyFlags::ISSUERS_HOVER);
        self.pending_dirty.insert(DirtyFlags::ISSUERS_TABLE);
        self.pending_dirty.insert(DirtyFlags::LEDGER_HEADER_SUMMARY);
        self.pending_dirty.insert(DirtyFlags::LEDGER_ROWS);
        self.flush_dirty(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        let account_id = self.account_id.clone()?;
        let snapshot = self.snapshot.clone()?;
        Some(EtfWarm {
            account_id,
            snapshot,
            config: self.config.clone(),
            viewport: self.viewport,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.release_active_drag(ctx);
        if let Some(service) = self.service.as_mut() {
            service.shutdown();
        }
        self.view.unmount(ctx.ui.window);
        ctx.ui.clear_children(self.header_slot);
        ctx.ui.clear_children(self.body_slot);
        let root = ctx.ui.root();
        ctx.ui.window.mark_layout_dirty(root);
        ctx.ui.window.mark_scene_dirty();
    }
}
