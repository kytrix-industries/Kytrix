use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::address::{EvmAddress, EvmTxHash};
use market_model::instrument::ListingKey;
use smol_str::SmolStr;
use ui::{controls::card_grid::CardGridDragEvent, math::LogicalPoint, runtime::types::Dispatcher};

use crate::{
    address_book::{BundleId, ReorderPlacement},
    config::{
        ActivitySubTab, AnalyticsRange, AnalyticsScopeMode, AnalyticsSeriesMode, DomainTab,
        DustFilter, HistoryWindow, OrdersSubTab, OverviewViewMode, PositionsSubTab,
    },
    engine::MasterCategory,
    model::{DetailTarget, MasterSortColumn, RowKey},
    view::modals::PendingDeleteTarget,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WalletRenderCounters {
    pub header_rebuilds: u64,
    pub left_list_rebuilds: u64,
    pub toolbar_rebuilds: u64,
    pub master_table_rebuilds: u64,
    pub master_cards_rebuilds: u64,
    pub table_rebuilds: u64,
    pub analytics_rebuilds: u64,
    pub chart_base_rebuilds: u64,
    pub hover_card_rebuilds: u64,
    pub modal_rebuilds: u64,
    pub full_projections: u64,
    pub incremental_coin_revals: u64,
    pub sort_recomputes: u64,
}

impl WalletRenderCounters {
    pub const fn zero() -> Self {
        Self {
            header_rebuilds: 0,
            left_list_rebuilds: 0,
            toolbar_rebuilds: 0,
            master_table_rebuilds: 0,
            master_cards_rebuilds: 0,
            table_rebuilds: 0,
            analytics_rebuilds: 0,
            chart_base_rebuilds: 0,
            hover_card_rebuilds: 0,
            modal_rebuilds: 0,
            full_projections: 0,
            incremental_coin_revals: 0,
            sort_recomputes: 0,
        }
    }
}

thread_local! {
    static TELEMETRY_COUNTERS: Cell<WalletRenderCounters> =
        const { Cell::new(WalletRenderCounters::zero()) };
}

pub fn telemetry_counters() -> WalletRenderCounters {
    TELEMETRY_COUNTERS.with(Cell::get)
}

pub fn reset_telemetry_counters() {
    TELEMETRY_COUNTERS.with(|c| c.set(WalletRenderCounters::zero()));
}

pub(crate) fn bump_counter(update: impl FnOnce(&mut WalletRenderCounters)) {
    TELEMETRY_COUNTERS.with(|c| {
        let mut val = c.get();
        update(&mut val);
        c.set(val);
    });
}

pub type ActionSink = Rc<RefCell<Vec<ViewAction>>>;

pub fn push_action(actions: &ActionSink, dispatcher: &Dispatcher, action: ViewAction) {
    actions.borrow_mut().push(action);
    dispatcher.wake();
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MasterCardKey {
    Bundle(RowKey),
    Wallet(EvmAddress),
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    BodyResized {
        width: f32,
        height: f32,
    },
    OpenDetail(DetailTarget),
    CloseDetail,
    SelectDomainTab(DomainTab),
    SelectTargetCombobox(Option<usize>),
    LeftListSearchChanged(SmolStr),
    LeftListScrollTo(f32),
    MasterSearchChanged(SmolStr),
    SetOverviewViewMode(OverviewViewMode),
    SetTagFilter(Option<SmolStr>),
    SetMasterSort(Option<MasterSortColumn>),
    CycleMasterSort(MasterSortColumn),
    ToggleMasterCategoryCollapsed(MasterCategory),
    ToggleSubExpand(EvmAddress),
    ReorderInBand {
        target: DetailTarget,
        anchor: DetailTarget,
        placement: ReorderPlacement,
    },
    OpenContextMenu {
        target: DetailTarget,
        pos: LogicalPoint,
    },
    MasterScrollTo(f32),
    MasterTableViewportResized,
    MasterCardsViewportResized,
    MasterCardDrag(CardGridDragEvent<MasterCardKey>),
    MasterHoverChange {
        target: Option<DetailTarget>,
        point: Option<LogicalPoint>,
    },
    MasterHoverMove {
        target: DetailTarget,
        point: LogicalPoint,
    },
    ToggleMasterFilterPopover,
    MasterFilterPopoverDismissed,
    SetPositionsSubTab(PositionsSubTab),
    SetDexFilter(Option<SmolStr>),
    SetDustFilter(DustFilter),
    SetCoinSearch(SmolStr),
    SetOrdersSubTab(OrdersSubTab),
    SetActivitySubTab(ActivitySubTab),
    SetHistoryWindow(HistoryWindow),
    SetFeedCategory(u8),
    SetAnalyticsRange(AnalyticsRange),
    SetAnalyticsSeries(AnalyticsSeriesMode),
    SetAnalyticsScope(AnalyticsScopeMode),
    ToggleAnalyticsDrawdown,
    ToggleOverflowPopover,
    OverflowPopoverDismissed,
    ToggleAlertsPopover,
    AlertsPopoverDismissed,
    ConnectHyperliquid,
    OpenConnections,
    RetryTarget(DetailTarget),
    RetryWallet(EvmAddress),
    RetryAllFailed,
    TableSortColumn(u8),
    TableScrollYTo(f32),
    TableScrollXTo(f32),
    TableViewportResized {
        width: f32,
        height: f32,
    },
    TableHoverChange {
        key: Option<RowKey>,
        point: Option<LogicalPoint>,
    },
    TableHoverMove {
        key: RowKey,
        point: LogicalPoint,
    },
    TableRowClick(RowKey),
    TableRowContextMenu {
        key: RowKey,
        pos: LogicalPoint,
    },
    ContextPublishInstrument(ListingKey),
    ContextFilterCoin(SmolStr),
    ContextClearCoinFilter,
    ContextCopyAddress(EvmAddress),
    ContextCopyCoin(SmolStr),
    ContextCopyTx(EvmTxHash),
    ContextOpenAddressExplorer(EvmAddress),
    ContextOpenTxExplorer(EvmTxHash),
    AnalyticsViewportResized {
        width: f32,
        height: f32,
    },
    AnalyticsChartHostResized,
    EquityChartHover {
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
    },
    EquityChartLeave,
    DrawdownChartHover {
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
    },
    DrawdownChartLeave,
    DailyPnlChartHover {
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
    },
    DailyPnlChartLeave,
    CoinPnlChartHover {
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
    },
    CoinPnlChartLeave,
    CoinPnlBarClick(f32),
    TreemapTileHover(Option<usize>),
    TreemapTileClick(usize),
    OpenManageModal,
    OpenManageModalEditWallet(EvmAddress),
    OpenManageModalEditBundle(BundleId),
    CloseManageModal(u64),
    ManageModalTab(usize),
    ManageAddDraftChanged(SmolStr),
    ManageAddWalletSubmit,
    ToggleWalletAlerts(EvmAddress),
    ManageEditDraftAlias(SmolStr),
    ManageEditDraftTags(SmolStr),
    ManageEditDraftNote(SmolStr),
    ManageEditDraftColor(u8),
    ManageEditToggleAlerts,
    ManageEditSave,
    ManageEditCancel,
    CloseEditWalletModal(u64),
    ManageListScrollDelta(f32),
    ManageListScrollTo(f32),
    ManageListViewportResized {
        height: f32,
    },
    OpenCreateBundleModal,
    BundleDraftName(SmolStr),
    BundleDraftColor(u8),
    BundleDraftToggleIncludeSubs,
    BundleDraftSearchChanged(SmolStr),
    BundleDraftToggleMember(EvmAddress),
    BundleDraftSave,
    BundleDraftCancel,
    CloseBundleModal(u64),
    TogglePinWallet(EvmAddress),
    TogglePinBundle(BundleId),
    RequestUpgradeWs(EvmAddress),
    RequestDowngradeRest(EvmAddress),
    ConfirmSwapWsSlot {
        upgrade: EvmAddress,
        downgrade: EvmAddress,
    },
    CloseSwapModal(u64),
    CancelSwapModal,
    RequestDeleteWallet(EvmAddress),
    RequestDeleteBundle(BundleId),
    ConfirmDelete(PendingDeleteTarget),
    CancelDelete,
    AlertToggleMaster,
    AlertToggleToast,
    AlertToggleSound,
    AlertToggleLargeFill,
    AlertTogglePositionFlip,
    AlertToggleLiquidation,
    AlertToggleLiqDistance,
    AlertToggleTwap,
    AlertToggleLargeTransfer,
    AlertSetMinNotional(u64),
    AlertSetLiqDistancePct(u8),
}
