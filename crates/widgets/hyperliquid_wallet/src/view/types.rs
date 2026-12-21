use std::cell::Cell;

use data_core::address::EvmAddress;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    color::Color,
    kit::context::UiContext,
    math::{LogicalPoint, LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

use crate::{
    charts::EquityChartMode,
    config::{
        AlertConfig, ExplorerProvider, HistoryWindow, OverviewChartMode, PortfolioRange,
        PortfolioScope, TimelineMetric, TimelineWindow, WalletSortKey,
    },
    engine::{LiveFeedCategory, TableSortColumn},
};

pub const SPLIT_BREAKPOINT_PX: f32 = 900.0;
pub const SIDEBAR_WIDTH_PX: f32 = 264.0;
pub const DETAIL_KPI_HEIGHT_PX: f32 = 48.0;
pub const TOOLBAR_HEIGHT_PX: f32 = 32.0;
pub const TABLE_HEADER_HEIGHT_PX: f32 = 24.0;
pub const TABLE_ROW_HEIGHT_PX: f32 = 28.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutMode {
    #[default]
    SplitWide,
    CompactNarrow,
}

impl LayoutMode {
    pub fn from_width(width: f32) -> Self {
        if width >= SPLIT_BREAKPOINT_PX {
            Self::SplitWide
        } else {
            Self::CompactNarrow
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkspaceStage {
    #[default]
    Overview,
    LiveFeed,
    Detail(EvmAddress),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PrimaryDetailTab {
    #[default]
    Analytics = 0,
    Positions = 1,
    Orders = 2,
    Fills = 3,
    Ledger = 4,
}

impl PrimaryDetailTab {
    pub const ALL: [Self; 5] = [
        Self::Analytics,
        Self::Positions,
        Self::Orders,
        Self::Fills,
        Self::Ledger,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Analytics,
            1 => Self::Positions,
            2 => Self::Orders,
            3 => Self::Fills,
            _ => Self::Ledger,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Analytics => "widget.hyperliquid_wallet.tab_analytics",
            Self::Positions => "widget.hyperliquid_wallet.tab_positions",
            Self::Orders => "widget.hyperliquid_wallet.tab_orders",
            Self::Fills => "widget.hyperliquid_wallet.tab_fills",
            Self::Ledger => "widget.hyperliquid_wallet.tab_ledger",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PositionsSubTab {
    #[default]
    Perps = 0,
    Spot = 1,
    Vaults = 2,
}

impl PositionsSubTab {
    pub const ALL: [Self; 3] = [Self::Perps, Self::Spot, Self::Vaults];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Perps,
            1 => Self::Spot,
            _ => Self::Vaults,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Perps => "widget.hyperliquid_wallet.subtab_perps",
            Self::Spot => "widget.hyperliquid_wallet.subtab_spot",
            Self::Vaults => "widget.hyperliquid_wallet.subtab_vaults",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OrdersSubTab {
    #[default]
    Open = 0,
    Historical = 1,
    Twap = 2,
}

impl OrdersSubTab {
    pub const ALL: [Self; 3] = [Self::Open, Self::Historical, Self::Twap];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Open,
            1 => Self::Historical,
            _ => Self::Twap,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Open => "widget.hyperliquid_wallet.subtab_open_orders",
            Self::Historical => "widget.hyperliquid_wallet.subtab_historical_orders",
            Self::Twap => "widget.hyperliquid_wallet.subtab_twap",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LedgerSubTab {
    #[default]
    Transfers = 0,
    Funding = 1,
}

impl LedgerSubTab {
    pub const ALL: [Self; 2] = [Self::Transfers, Self::Funding];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Transfers,
            _ => Self::Funding,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Transfers => "widget.hyperliquid_wallet.subtab_transfers",
            Self::Funding => "widget.hyperliquid_wallet.subtab_funding",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WalletRenderCounters {
    pub toolbar_rebuilds: u64,
    pub sidebar_rebuilds: u64,
    pub overview_rebuilds: u64,
    pub table_rebuilds: u64,
    pub analytics_rebuilds: u64,
    pub chart_base_rebuilds: u64,
    pub hover_card_rebuilds: u64,
    pub slot_updates: u64,
}

thread_local! {
    static WALLET_COUNTERS: Cell<WalletRenderCounters> = const { Cell::new(WalletRenderCounters {
        toolbar_rebuilds: 0,
        sidebar_rebuilds: 0,
        overview_rebuilds: 0,
        table_rebuilds: 0,
        analytics_rebuilds: 0,
        chart_base_rebuilds: 0,
        hover_card_rebuilds: 0,
        slot_updates: 0,
    }) };
}

pub fn wallet_render_counters() -> WalletRenderCounters {
    WALLET_COUNTERS.with(Cell::get)
}

pub fn reset_wallet_render_counters() {
    WALLET_COUNTERS.with(|c| c.set(WalletRenderCounters::default()));
}

pub fn bump_toolbar_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.toolbar_rebuilds = cur.toolbar_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_sidebar_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.sidebar_rebuilds = cur.sidebar_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_overview_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.overview_rebuilds = cur.overview_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_table_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.table_rebuilds = cur.table_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_analytics_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.analytics_rebuilds = cur.analytics_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_chart_base_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.chart_base_rebuilds = cur.chart_base_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_hover_card_rebuild() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.hover_card_rebuilds = cur.hover_card_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_slot_update() {
    WALLET_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.slot_updates = cur.slot_updates.wrapping_add(1);
        c.set(cur);
    });
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    OpenOverview,
    OpenLiveFeed,
    SelectWallet(EvmAddress),
    BackFromDetail,
    SelectDetailTab(PrimaryDetailTab),
    SelectPositionsSubTab(PositionsSubTab),
    SelectOrdersSubTab(OrdersSubTab),
    SelectLedgerSubTab(LedgerSubTab),
    SetPortfolioRange(PortfolioRange),
    SetPortfolioScope(PortfolioScope),
    SetWalletSortKey(WalletSortKey),
    FlipWalletSortDir,
    SetTagFilter(Option<SmolStr>),
    SetOverviewChartMode(OverviewChartMode),
    TogglePrivacy,
    SetExplorer(ExplorerProvider),
    ToggleHideSpotDust(bool),
    SetHistoryWindow(HistoryWindow),
    SetTimelineWindow(TimelineWindow),
    SetTimelineMetric(TimelineMetric),
    SetEquityChartMode(EquityChartMode),
    RefreshAll,
    RefreshWallet(EvmAddress),
    SetFeedWallet(Option<EvmAddress>),
    SetFeedTag(Option<SmolStr>),
    SetFeedCategory(LiveFeedCategory),
    SetFeedMinNotional(u64),
    SetSearchCoin(SmolStr),
    SetDexFilter(Option<SmolStr>),
    ClearTimeBucketFilter,
    ToggleTableSort(TableSortColumn),
    ScrollTable(f32),
    SetTableScroll(f32),
    TableRowClick(usize),
    TableRightClick {
        row_index: usize,
        position: LogicalPoint,
    },
    ScrollOverview(f32),
    SetOverviewScroll(f32),
    ScrollAnalytics(f32),
    SetAnalyticsScroll(f32),
    OverviewChartHover {
        slot: usize,
        position: LogicalPoint,
    },
    OverviewChartLeave(usize),
    EquityChartHover(LogicalPoint),
    EquityChartLeave,
    DrawdownChartHover(LogicalPoint),
    DrawdownChartLeave,
    DailyChartHover(LogicalPoint),
    DailyChartLeave,
    CoinChartHover(LogicalPoint),
    CoinChartLeave,
    TimelineChartHover(LogicalPoint),
    TimelineChartLeave,
    TimelineChartClick(LogicalPoint),
    TreemapHover(Option<usize>),
    CopyText(SmolStr),
    OpenUrl(SmolStr),
    FilterByCoin(SmolStr),
    ClearCoinFilter,
    OpenManageWallets,
    EditWallet(EvmAddress),
    CloseManageWallets,
    ToggleAlertsPopover(NodeId),
    CloseAlertsPopover,
    UpdateAlertConfig(AlertConfig),
    SubmitAddWallet {
        address: SmolStr,
        alias: SmolStr,
        note: SmolStr,
        tags_csv: SmolStr,
        color_index: u8,
        alerts_enabled: bool,
    },
    SubmitUpdateWallet {
        address: EvmAddress,
        alias: SmolStr,
        note: SmolStr,
        tags_csv: SmolStr,
        color_index: u8,
        alerts_enabled: bool,
    },
    MoveWallet {
        address: EvmAddress,
        delta: i32,
    },
    DeleteWallet(EvmAddress),
    ScrollDialogWallets(f32),
    SetDialogWalletsScroll(f32),
}

pub fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

pub fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

pub fn row_w(gap: f32) -> LayoutStyle {
    ls().row().width_percent(1.0).gap(px(gap), px(0.0))
}

pub fn col_w(gap: f32) -> LayoutStyle {
    ls().column().width_percent(1.0).gap(px(0.0), px(gap))
}

pub fn col_g(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap))
}

pub fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

pub fn single_line_ts(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

pub fn mount_divider_h(ctx: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    ctx.mount_box(
        parent,
        ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    )
}

pub fn mount_divider_v(ctx: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    ctx.mount_box(
        parent,
        ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    )
}

pub fn update_text_diff(
    window: &mut ui::app::Window,
    node: NodeId,
    cache: &mut (SmolStr, Color),
    text: SmolStr,
    color: Color,
) -> bool {
    let mut changed = false;
    if cache.0 != text {
        cache.0 = text.clone();
        window.set_text_paint_only(node, text);
        changed = true;
    }
    if cache.1 != color {
        cache.1 = color;
        window.set_text_color(node, color);
        changed = true;
    }
    changed
}

pub struct GpuRatioBar {
    track: NodeId,
    fill: NodeId,
    last_ratio: f32,
    last_width: f32,
}

impl GpuRatioBar {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, height_px: f32) -> Self {
        let p = ctx.theme.palette;
        let radius = ctx.theme.radius.base;
        let track = ctx.mount_box(
            parent,
            ls().width_percent(1.0)
                .height(px(height_px))
                .flex_shrink(0.0)
                .overflow_hidden(),
            bg_vis(p.market_down, radius),
        );
        ctx.window.set_pointer_transparent(track, true);
        let fill = ctx.mount_box(
            track,
            ls().width_percent(1.0).height_percent(1.0),
            bg_vis(p.market_up, radius),
        );
        ctx.window.set_pointer_transparent(fill, true);
        Self {
            track,
            fill,
            last_ratio: -1.0,
            last_width: -1.0,
        }
    }

    pub fn set_ratio(&mut self, window: &mut ui::app::Window, ratio: f32, default_width: f32) {
        let r = ratio.clamp(0.0, 1.0);
        let w = window
            .node_geometry(self.track)
            .map_or(default_width, |g| g.world_rect.size.width.value().max(12.0));
        if (self.last_ratio - r).abs() > 0.01 || (self.last_width - w).abs() > 0.5 {
            self.last_ratio = r;
            self.last_width = w;
            window.set_motion_scalar(self.fill, PropertyKind::TranslateX, -(1.0 - r) * w);
        }
    }
}
