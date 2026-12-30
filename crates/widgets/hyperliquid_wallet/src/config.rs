use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::model::MasterSortColumn;

pub const HYPERLIQUID_WALLET_SCHEMA_VERSION: WidgetConfigSchemaVersion =
    WidgetConfigSchemaVersion::new(4);

pub const MIN_ALERT_NOTIONAL_USD: u64 = 100;
pub const MAX_ALERT_NOTIONAL_USD: u64 = 100_000_000;
pub const DEFAULT_ALERT_NOTIONAL_USD: u64 = 25_000;
pub const MIN_LIQ_DISTANCE_THRESHOLD_PCT: u8 = 1;
pub const MAX_LIQ_DISTANCE_THRESHOLD_PCT: u8 = 50;
pub const DEFAULT_LIQ_DISTANCE_THRESHOLD_PCT: u8 = 10;

const fn default_true() -> bool {
    true
}

const fn default_liq_distance_threshold_pct() -> u8 {
    DEFAULT_LIQ_DISTANCE_THRESHOLD_PCT
}

const fn default_min_notional_usd() -> u64 {
    DEFAULT_ALERT_NOTIONAL_USD
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainTab {
    #[default]
    Positions,
    Orders,
    Activity,
    Analytics,
}

impl DomainTab {
    pub const ALL: [Self; 4] = [
        Self::Positions,
        Self::Orders,
        Self::Activity,
        Self::Analytics,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Positions => 0,
            Self::Orders => 1,
            Self::Activity => 2,
            Self::Analytics => 3,
        }
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Positions),
            1 => Some(Self::Orders),
            2 => Some(Self::Activity),
            3 => Some(Self::Analytics),
            _ => None,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Positions => "widget.hyperliquid_wallet.tabs.positions",
            Self::Orders => "widget.hyperliquid_wallet.tabs.orders",
            Self::Activity => "widget.hyperliquid_wallet.tabs.activity",
            Self::Analytics => "widget.hyperliquid_wallet.tabs.analytics",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewViewMode {
    #[default]
    Table,
    Cards,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionsSubTab {
    #[default]
    Perps,
    Spot,
    VaultsAndStaking,
    BorrowLend,
}

impl PositionsSubTab {
    pub const ALL: [Self; 4] = [
        Self::Perps,
        Self::Spot,
        Self::VaultsAndStaking,
        Self::BorrowLend,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Perps => "widget.hyperliquid_wallet.positions.subtab_perps",
            Self::Spot => "widget.hyperliquid_wallet.positions.subtab_spot",
            Self::VaultsAndStaking => "widget.hyperliquid_wallet.positions.subtab_vaults_staking",
            Self::BorrowLend => "widget.hyperliquid_wallet.positions.subtab_borrow_lend",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrdersSubTab {
    #[default]
    OpenOrders,
    Twap,
    HistoricalOrders,
}

impl OrdersSubTab {
    pub const ALL: [Self; 3] = [Self::OpenOrders, Self::Twap, Self::HistoricalOrders];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::OpenOrders => "widget.hyperliquid_wallet.orders.subtab_open",
            Self::Twap => "widget.hyperliquid_wallet.orders.subtab_twap",
            Self::HistoricalOrders => "widget.hyperliquid_wallet.orders.subtab_historical",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivitySubTab {
    #[default]
    LiveFeed,
    Fills,
    Funding,
    Ledger,
}

impl ActivitySubTab {
    pub const ALL: [Self; 4] = [Self::LiveFeed, Self::Fills, Self::Funding, Self::Ledger];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::LiveFeed => "widget.hyperliquid_wallet.activity.subtab_live_feed",
            Self::Fills => "widget.hyperliquid_wallet.activity.subtab_fills",
            Self::Funding => "widget.hyperliquid_wallet.activity.subtab_funding",
            Self::Ledger => "widget.hyperliquid_wallet.activity.subtab_ledger",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DustFilter {
    Off,
    #[default]
    Usd1,
    Usd10,
    Usd100,
}

impl DustFilter {
    pub const ALL: [Self; 4] = [Self::Off, Self::Usd1, Self::Usd10, Self::Usd100];

    pub const fn threshold_usd(self) -> f64 {
        match self {
            Self::Off => 0.0,
            Self::Usd1 => 1.0,
            Self::Usd10 => 10.0,
            Self::Usd100 => 100.0,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Off => "widget.hyperliquid_wallet.toolbar.dust_off",
            Self::Usd1 => "widget.hyperliquid_wallet.toolbar.dust_1",
            Self::Usd10 => "widget.hyperliquid_wallet.toolbar.dust_10",
            Self::Usd100 => "widget.hyperliquid_wallet.toolbar.dust_100",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsRange {
    Day,
    Week,
    #[default]
    Month,
    AllTime,
}

impl AnalyticsRange {
    pub const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::AllTime];

    pub const fn duration_ms(self) -> Option<i64> {
        match self {
            Self::Day => Some(86_400_000),
            Self::Week => Some(7 * 86_400_000),
            Self::Month => Some(30 * 86_400_000),
            Self::AllTime => None,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Day => "widget.hyperliquid_wallet.toolbar.window_24h",
            Self::Week => "widget.hyperliquid_wallet.toolbar.window_7d",
            Self::Month => "widget.hyperliquid_wallet.toolbar.window_30d",
            Self::AllTime => "widget.hyperliquid_wallet.toolbar.window_all",
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, PartialEq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum HistoryWindow {
    H24,
    #[default]
    D7,
    D30,
    D90,
}

impl HistoryWindow {
    pub const ALL: [Self; 4] = [Self::H24, Self::D7, Self::D30, Self::D90];

    pub const fn duration_ms(self) -> i64 {
        match self {
            Self::H24 => 86_400_000,
            Self::D7 => 7 * 86_400_000,
            Self::D30 => 30 * 86_400_000,
            Self::D90 => 90 * 86_400_000,
        }
    }

    pub const fn covers(self, other: Self) -> bool {
        self.duration_ms() >= other.duration_ms()
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::H24 => "widget.hyperliquid_wallet.toolbar.window_24h",
            Self::D7 => "widget.hyperliquid_wallet.toolbar.window_7d",
            Self::D30 => "widget.hyperliquid_wallet.toolbar.window_30d",
            Self::D90 => "widget.hyperliquid_wallet.toolbar.window_90d",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsSeriesMode {
    #[default]
    Equity,
    CumulativePnl,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsScopeMode {
    #[default]
    TotalAccount,
    PerpOnly,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    #[default]
    Desc,
}

impl SortDirection {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct SortSpec {
    pub column: u8,
    pub direction: SortDirection,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TableKind {
    Perps,
    Spot,
    VaultsAndStaking,
    BorrowLend,
    OpenOrders,
    Twap,
    HistoricalOrders,
    LiveFeed,
    Fills,
    Funding,
    Ledger,
}

impl TableKind {
    pub const fn max_columns(self) -> u8 {
        match self {
            Self::Perps => 13,
            Self::Spot => 8,
            Self::VaultsAndStaking => 6,
            Self::BorrowLend => 6,
            Self::OpenOrders => 10,
            Self::Twap => 9,
            Self::HistoricalOrders => 8,
            Self::LiveFeed => 7,
            Self::Fills => 9,
            Self::Funding => 6,
            Self::Ledger => 7,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableSortPrefs {
    pub perps: Option<SortSpec>,
    pub spot: Option<SortSpec>,
    pub vaults_staking: Option<SortSpec>,
    pub borrow_lend: Option<SortSpec>,
    pub open_orders: Option<SortSpec>,
    pub twap: Option<SortSpec>,
    pub historical_orders: Option<SortSpec>,
    pub fills: Option<SortSpec>,
    pub funding: Option<SortSpec>,
    pub ledger: Option<SortSpec>,
}

impl TableSortPrefs {
    pub const fn get(&self, table: TableKind) -> Option<SortSpec> {
        match table {
            TableKind::LiveFeed => None,
            TableKind::Perps => self.perps,
            TableKind::Spot => self.spot,
            TableKind::VaultsAndStaking => self.vaults_staking,
            TableKind::BorrowLend => self.borrow_lend,
            TableKind::OpenOrders => self.open_orders,
            TableKind::Twap => self.twap,
            TableKind::HistoricalOrders => self.historical_orders,
            TableKind::Fills => self.fills,
            TableKind::Funding => self.funding,
            TableKind::Ledger => self.ledger,
        }
    }

    pub fn set(&mut self, table: TableKind, spec: Option<SortSpec>) {
        if matches!(table, TableKind::LiveFeed) {
            return;
        }
        let valid = spec.filter(|s| s.column < table.max_columns());
        match table {
            TableKind::LiveFeed => {}
            TableKind::Perps => self.perps = valid,
            TableKind::Spot => self.spot = valid,
            TableKind::VaultsAndStaking => self.vaults_staking = valid,
            TableKind::BorrowLend => self.borrow_lend = valid,
            TableKind::OpenOrders => self.open_orders = valid,
            TableKind::Twap => self.twap = valid,
            TableKind::HistoricalOrders => self.historical_orders = valid,
            TableKind::Fills => self.fills = valid,
            TableKind::Funding => self.funding = valid,
            TableKind::Ledger => self.ledger = valid,
        }
    }

    pub fn toggle_column(&mut self, table: TableKind, column: u8) -> SortSpec {
        if matches!(table, TableKind::LiveFeed) {
            return SortSpec {
                column: 0,
                direction: SortDirection::Desc,
            };
        }
        let clamped = column.min(table.max_columns().saturating_sub(1));
        let next = match self.get(table) {
            Some(prev) if prev.column == clamped => SortSpec {
                column: clamped,
                direction: prev.direction.toggle(),
            },
            _ => SortSpec {
                column: clamped,
                direction: SortDirection::Desc,
            },
        };
        self.set(table, Some(next));
        next
    }

    pub fn sanitize(&mut self) {
        sanitize_sort_slot(&mut self.perps, TableKind::Perps);
        sanitize_sort_slot(&mut self.spot, TableKind::Spot);
        sanitize_sort_slot(&mut self.vaults_staking, TableKind::VaultsAndStaking);
        sanitize_sort_slot(&mut self.borrow_lend, TableKind::BorrowLend);
        sanitize_sort_slot(&mut self.open_orders, TableKind::OpenOrders);
        sanitize_sort_slot(&mut self.twap, TableKind::Twap);
        sanitize_sort_slot(&mut self.historical_orders, TableKind::HistoricalOrders);
        sanitize_sort_slot(&mut self.fills, TableKind::Fills);
        sanitize_sort_slot(&mut self.funding, TableKind::Funding);
        sanitize_sort_slot(&mut self.ledger, TableKind::Ledger);
    }
}

fn sanitize_sort_slot(slot: &mut Option<SortSpec>, table: TableKind) {
    if let Some(spec) = slot
        && spec.column >= table.max_columns()
    {
        *slot = None;
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertConfig {
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub toast_enabled: bool,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_true")]
    pub large_fill: bool,
    #[serde(default = "default_true")]
    pub position_flip: bool,
    #[serde(default = "default_true")]
    pub liquidation: bool,
    #[serde(default = "default_true")]
    pub liq_distance_warning: bool,
    #[serde(default = "default_liq_distance_threshold_pct")]
    pub liq_distance_threshold_pct: u8,
    #[serde(default = "default_true")]
    pub twap_lifecycle: bool,
    #[serde(default = "default_true")]
    pub large_transfer: bool,
    #[serde(default = "default_min_notional_usd")]
    pub min_notional_usd: u64,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            toast_enabled: true,
            sound_enabled: true,
            large_fill: true,
            position_flip: true,
            liquidation: true,
            liq_distance_warning: true,
            liq_distance_threshold_pct: DEFAULT_LIQ_DISTANCE_THRESHOLD_PCT,
            twap_lifecycle: true,
            large_transfer: true,
            min_notional_usd: DEFAULT_ALERT_NOTIONAL_USD,
        }
    }
}

impl AlertConfig {
    pub fn sanitize(&mut self) {
        self.liq_distance_threshold_pct = self.liq_distance_threshold_pct.clamp(
            MIN_LIQ_DISTANCE_THRESHOLD_PCT,
            MAX_LIQ_DISTANCE_THRESHOLD_PCT,
        );
        self.min_notional_usd = self
            .min_notional_usd
            .clamp(MIN_ALERT_NOTIONAL_USD, MAX_ALERT_NOTIONAL_USD);
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HyperliquidWalletConfig {
    pub overview_view_mode: OverviewViewMode,
    pub master_sort_column: Option<MasterSortColumn>,
    pub master_sort_dir: SortDirection,
    pub master_tag_filter: Option<SmolStr>,
    pub bundles_collapsed: bool,
    pub wallets_collapsed: bool,
    pub positions_subtab: PositionsSubTab,
    pub orders_subtab: OrdersSubTab,
    pub activity_subtab: ActivitySubTab,
    pub analytics_range: AnalyticsRange,
    pub analytics_series: AnalyticsSeriesMode,
    pub analytics_scope: AnalyticsScopeMode,
    pub analytics_show_drawdown: bool,
    pub history_window: HistoryWindow,
    pub dust_filter: DustFilter,
    pub alerts: AlertConfig,
    pub sort_prefs: TableSortPrefs,
}

impl HyperliquidWalletConfig {
    pub fn sanitize(&mut self) {
        self.alerts.sanitize();
        self.sort_prefs.sanitize();
        if let Some(tag) = &self.master_tag_filter
            && tag.trim().is_empty()
        {
            self.master_tag_filter = None;
        }
    }

    pub fn cycle_master_sort(&mut self, column: MasterSortColumn) {
        match (self.master_sort_column, self.master_sort_dir) {
            (Some(c), SortDirection::Desc) if c == column => {
                self.master_sort_dir = SortDirection::Asc;
            }
            (Some(c), SortDirection::Asc) if c == column => {
                self.master_sort_column = None;
                self.master_sort_dir = SortDirection::Desc;
            }
            _ => {
                self.master_sort_column = Some(column);
                self.master_sort_dir = SortDirection::Desc;
            }
        }
    }
}

impl WidgetConfig for HyperliquidWalletConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = HYPERLIQUID_WALLET_SCHEMA_VERSION;
}
