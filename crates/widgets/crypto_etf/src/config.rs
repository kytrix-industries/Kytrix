use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use time::{Date, Duration, Month};
use widget::{
    persistence::{WidgetConfig, WidgetConfigSchemaVersion},
    services::LanguageState,
};

use crate::model::{EtfAsset, EtfAssetMatrix};

pub const MAX_COMPARE_FUNDS: usize = 6;
pub const DEFAULT_ISSUERS_COMPARE_COUNT: usize = 5;

const fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EtfView {
    #[default]
    Flow,
    Issuers,
    Ledger,
}

impl EtfView {
    pub const ALL: [Self; 3] = [Self::Flow, Self::Issuers, Self::Ledger];

    pub const fn index(self) -> usize {
        match self {
            Self::Flow => 0,
            Self::Issuers => 1,
            Self::Ledger => 2,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Flow),
            1 => Some(Self::Issuers),
            2 => Some(Self::Ledger),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Flow => "flow",
            Self::Issuers => "issuers",
            Self::Ledger => "ledger",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Flow => "widget.crypto_etf.view_flow",
            Self::Issuers => "widget.crypto_etf.view_issuers",
            Self::Ledger => "widget.crypto_etf.view_ledger",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EtfGranularity {
    #[default]
    Daily,
    Weekly,
    Monthly,
}

impl EtfGranularity {
    pub const ALL: [Self; 3] = [Self::Daily, Self::Weekly, Self::Monthly];

    pub const fn index(self) -> usize {
        match self {
            Self::Daily => 0,
            Self::Weekly => 1,
            Self::Monthly => 2,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Daily),
            1 => Some(Self::Weekly),
            2 => Some(Self::Monthly),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Daily => "1d",
            Self::Weekly => "1w",
            Self::Monthly => "1m",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Daily => "widget.crypto_etf.granularity_1d",
            Self::Weekly => "widget.crypto_etf.granularity_1w",
            Self::Monthly => "widget.crypto_etf.granularity_1m",
        }
    }

    pub const fn unit_label_key(self) -> &'static str {
        match self {
            Self::Daily => "widget.crypto_etf.unit_day",
            Self::Weekly => "widget.crypto_etf.unit_week",
            Self::Monthly => "widget.crypto_etf.unit_month",
        }
    }

    #[must_use]
    pub const fn step_window(self, window: EtfWindow) -> EtfWindow {
        match (self, window) {
            (Self::Weekly, EtfWindow::Days7) => EtfWindow::Days30,
            (Self::Monthly, EtfWindow::Days7 | EtfWindow::Days30) => EtfWindow::Days90,
            _ => window,
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }

    pub fn localized_unit(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.unit_label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EtfWindow {
    Days7,
    Days30,
    #[default]
    Days90,
    Days180,
    Year1,
    Ytd,
    All,
}

impl EtfWindow {
    pub const ALL: [Self; 7] = [
        Self::Days7,
        Self::Days30,
        Self::Days90,
        Self::Days180,
        Self::Year1,
        Self::Ytd,
        Self::All,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Days7 => 0,
            Self::Days30 => 1,
            Self::Days90 => 2,
            Self::Days180 => 3,
            Self::Year1 => 4,
            Self::Ytd => 5,
            Self::All => 6,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Days7),
            1 => Some(Self::Days30),
            2 => Some(Self::Days90),
            3 => Some(Self::Days180),
            4 => Some(Self::Year1),
            5 => Some(Self::Ytd),
            6 => Some(Self::All),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Days7 => "days_7",
            Self::Days30 => "days_30",
            Self::Days90 => "days_90",
            Self::Days180 => "days_180",
            Self::Year1 => "year_1",
            Self::Ytd => "ytd",
            Self::All => "all",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Days7 => "widget.crypto_etf.window_7d",
            Self::Days30 => "widget.crypto_etf.window_30d",
            Self::Days90 => "widget.crypto_etf.window_90d",
            Self::Days180 => "widget.crypto_etf.window_180d",
            Self::Year1 => "widget.crypto_etf.window_1y",
            Self::Ytd => "widget.crypto_etf.window_ytd",
            Self::All => "widget.crypto_etf.window_all",
        }
    }

    #[must_use]
    pub const fn clamp_granularity(self, granularity: EtfGranularity) -> EtfGranularity {
        match (self, granularity) {
            (Self::Days7, _) => EtfGranularity::Daily,
            (Self::Days30, EtfGranularity::Monthly) => EtfGranularity::Weekly,
            _ => granularity,
        }
    }

    pub fn cutoff_date(self, latest_date: Date) -> Option<Date> {
        match self {
            Self::All => None,
            Self::Days7 => Some(
                latest_date
                    .checked_sub(Duration::days(7))
                    .unwrap_or(Date::MIN),
            ),
            Self::Days30 => Some(
                latest_date
                    .checked_sub(Duration::days(30))
                    .unwrap_or(Date::MIN),
            ),
            Self::Days90 => Some(
                latest_date
                    .checked_sub(Duration::days(90))
                    .unwrap_or(Date::MIN),
            ),
            Self::Days180 => Some(
                latest_date
                    .checked_sub(Duration::days(180))
                    .unwrap_or(Date::MIN),
            ),
            Self::Year1 => Some(
                latest_date
                    .checked_sub(Duration::days(365))
                    .unwrap_or(Date::MIN),
            ),
            Self::Ytd => Some(
                Date::from_calendar_date(latest_date.year(), Month::January, 1)
                    .unwrap_or(Date::MIN),
            ),
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EtfBarMode {
    #[default]
    Net,
    Stacked,
}

impl EtfBarMode {
    pub const ALL: [Self; 2] = [Self::Net, Self::Stacked];

    pub const fn index(self) -> usize {
        match self {
            Self::Net => 0,
            Self::Stacked => 1,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Net),
            1 => Some(Self::Stacked),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Net => "net",
            Self::Stacked => "stacked",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Net => "widget.crypto_etf.mode_net",
            Self::Stacked => "widget.crypto_etf.mode_stacked",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EtfMaPeriod {
    #[default]
    Off,
    Days7,
    Days30,
}

impl EtfMaPeriod {
    pub const ALL: [Self; 3] = [Self::Off, Self::Days7, Self::Days30];

    pub const fn index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Days7 => 1,
            Self::Days30 => 2,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Off),
            1 => Some(Self::Days7),
            2 => Some(Self::Days30),
            _ => None,
        }
    }

    pub const fn days(self) -> Option<usize> {
        match self {
            Self::Off => None,
            Self::Days7 => Some(7),
            Self::Days30 => Some(30),
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Days7 => "ma_7d",
            Self::Days30 => "ma_30d",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Off => "widget.crypto_etf.ma_off",
            Self::Days7 => "widget.crypto_etf.ma_7d",
            Self::Days30 => "widget.crypto_etf.ma_30d",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IssuerSortColumn {
    Ticker,
    Latest,
    Window,
    #[default]
    Cumulative,
    WinRate,
}

impl IssuerSortColumn {
    pub const ALL: [Self; 5] = [
        Self::Ticker,
        Self::Latest,
        Self::Window,
        Self::Cumulative,
        Self::WinRate,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Ticker => "widget.crypto_etf.col_fund",
            Self::Latest => "widget.crypto_etf.col_latest",
            Self::Window => "widget.crypto_etf.col_window",
            Self::Cumulative => "widget.crypto_etf.col_cumulative",
            Self::WinRate => "widget.crypto_etf.col_win_rate",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct IssuerSortSpec {
    #[serde(default)]
    pub column: IssuerSortColumn,
    #[serde(default = "default_true")]
    pub descending: bool,
}

impl Default for IssuerSortSpec {
    fn default() -> Self {
        Self {
            column: IssuerSortColumn::Cumulative,
            descending: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CryptoEtfConfig {
    #[serde(default)]
    pub asset: EtfAsset,
    #[serde(default)]
    pub view: EtfView,
    #[serde(default)]
    pub flow_funds: Vec<SmolStr>,
    #[serde(default)]
    pub flow_granularity: EtfGranularity,
    #[serde(default)]
    pub flow_window: EtfWindow,
    #[serde(default)]
    pub bar_mode: EtfBarMode,
    #[serde(default = "default_true")]
    pub show_cumulative: bool,
    #[serde(default)]
    pub ma_period: EtfMaPeriod,
    #[serde(default)]
    pub issuers_window: EtfWindow,
    #[serde(default)]
    pub issuers_compare_funds: Vec<SmolStr>,
    #[serde(default)]
    pub issuer_sort: IssuerSortSpec,
    #[serde(default)]
    pub ledger_funds: Vec<SmolStr>,
    #[serde(default)]
    pub ledger_granularity: EtfGranularity,
    #[serde(default)]
    pub ledger_window: EtfWindow,
}

impl Default for CryptoEtfConfig {
    fn default() -> Self {
        Self {
            asset: EtfAsset::default(),
            view: EtfView::default(),
            flow_funds: Vec::new(),
            flow_granularity: EtfGranularity::default(),
            flow_window: EtfWindow::Days90,
            bar_mode: EtfBarMode::default(),
            show_cumulative: true,
            ma_period: EtfMaPeriod::default(),
            issuers_window: EtfWindow::Days90,
            issuers_compare_funds: Vec::new(),
            issuer_sort: IssuerSortSpec::default(),
            ledger_funds: Vec::new(),
            ledger_granularity: EtfGranularity::default(),
            ledger_window: EtfWindow::Days90,
        }
    }
}

fn sanitize_fund_subset(funds: &mut Vec<SmolStr>, matrix: &EtfAssetMatrix) -> bool {
    if funds.is_empty() {
        return false;
    }
    let original_len = funds.len();
    let mut seen_mask = 0u64;
    let mut write = 0usize;
    for read in 0..original_len {
        if let Some(ti) = matrix.ticker_index(funds[read].as_str()) {
            let bit = 1u64 << ti;
            if (seen_mask & bit) == 0 {
                seen_mask |= bit;
                if write != read {
                    funds.swap(write, read);
                }
                write += 1;
            }
        }
    }
    let mut changed = write != original_len;
    funds.truncate(write);
    let ticker_count = matrix.ticker_count();
    if ticker_count > 0 && funds.len() >= ticker_count {
        funds.clear();
        changed = true;
    }
    changed
}

fn sanitize_compare_funds(funds: &mut Vec<SmolStr>, matrix: &EtfAssetMatrix) -> bool {
    if funds.is_empty() {
        return false;
    }
    let original_len = funds.len();
    let mut seen_mask = 0u64;
    let mut write = 0usize;
    for read in 0..original_len {
        if write >= MAX_COMPARE_FUNDS {
            break;
        }
        if let Some(ti) = matrix.ticker_index(funds[read].as_str()) {
            let bit = 1u64 << ti;
            if (seen_mask & bit) == 0 {
                seen_mask |= bit;
                if write != read {
                    funds.swap(write, read);
                }
                write += 1;
            }
        }
    }
    let changed = write != original_len;
    funds.truncate(write);
    changed
}

impl CryptoEtfConfig {
    pub fn sanitize_for_asset(&mut self, matrix: &EtfAssetMatrix) -> bool {
        let mut changed = false;
        let clamped_flow = self.flow_window.clamp_granularity(self.flow_granularity);
        if clamped_flow != self.flow_granularity {
            self.flow_granularity = clamped_flow;
            changed = true;
        }
        let clamped_ledger = self
            .ledger_window
            .clamp_granularity(self.ledger_granularity);
        if clamped_ledger != self.ledger_granularity {
            self.ledger_granularity = clamped_ledger;
            changed = true;
        }
        if sanitize_fund_subset(&mut self.flow_funds, matrix) {
            changed = true;
        }
        if sanitize_fund_subset(&mut self.ledger_funds, matrix) {
            changed = true;
        }
        if sanitize_compare_funds(&mut self.issuers_compare_funds, matrix) {
            changed = true;
        }
        changed
    }

    pub fn effective_mask_for(matrix: &EtfAssetMatrix, funds: &[SmolStr]) -> u64 {
        if funds.is_empty() {
            return matrix.all_tickers_mask();
        }
        let mut mask = 0u64;
        for name in funds {
            if let Some(idx) = matrix.ticker_index(name.as_str()) {
                mask |= 1u64 << idx;
            }
        }
        mask
    }

    pub fn flow_mask(&self, matrix: &EtfAssetMatrix) -> u64 {
        Self::effective_mask_for(matrix, &self.flow_funds)
    }

    pub fn ledger_mask(&self, matrix: &EtfAssetMatrix) -> u64 {
        Self::effective_mask_for(matrix, &self.ledger_funds)
    }

    pub const fn active_window(&self) -> EtfWindow {
        match self.view {
            EtfView::Flow => self.flow_window,
            EtfView::Issuers => self.issuers_window,
            EtfView::Ledger => self.ledger_window,
        }
    }
}

impl WidgetConfig for CryptoEtfConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::new(2);
}
