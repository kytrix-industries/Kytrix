use ahash::AHashSet;
use data_core::address::EvmAddress;
use market_model::hyperliquid::HyperliquidPortfolioPeriod;
use serde::{Deserialize, Deserializer, Serialize, de};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use widget::{
    persistence::{WidgetConfig, WidgetConfigSchemaVersion},
    services::LanguageState,
};

pub const MAX_WALLET_ADDRESSES: usize = 10;
pub const MAX_ALIAS_LEN: usize = 24;
pub const MAX_NOTE_LEN: usize = 120;
pub const MAX_TAGS_PER_WALLET: usize = 8;
pub const MAX_TAG_LEN: usize = 24;
pub const WALLET_COLOR_COUNT: u8 = 9;
pub const DEFAULT_MIN_NOTIONAL_USD: u64 = 100_000;

const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum AddressValidationError {
    #[error("wallet address is empty")]
    Empty,
    #[error("invalid Hyperliquid wallet address")]
    Invalid,
    #[error("wallet address is already monitored")]
    Duplicate,
    #[error("monitoring limit reached")]
    LimitReached,
}

impl AddressValidationError {
    pub fn localize(self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Empty | Self::Invalid => lang.text("widget.hyperliquid_wallet.invalid_address"),
            Self::Duplicate => lang.text("widget.hyperliquid_wallet.already_monitored"),
            Self::LimitReached => lang.text("widget.hyperliquid_wallet.limit_reached"),
        }
    }
}

pub fn normalize_wallet_address(raw: &str) -> Result<EvmAddress, AddressValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AddressValidationError::Empty);
    }
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.len() != 40 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AddressValidationError::Invalid);
    }
    let canonical = format_smolstr!("0x{}", hex.to_ascii_lowercase());
    EvmAddress::parse(canonical.as_str()).map_err(|_| AddressValidationError::Invalid)
}

pub const fn clamp_color_index(index: u8) -> u8 {
    if index >= WALLET_COLOR_COUNT {
        WALLET_COLOR_COUNT - 1
    } else {
        index
    }
}

pub fn next_color_index(wallets: &[WalletEntry]) -> u8 {
    (wallets.len() as u8) % WALLET_COLOR_COUNT
}

pub fn sanitize_alias(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_ALIAS_LEN {
        SmolStr::new(trimmed)
    } else {
        trimmed.chars().take(MAX_ALIAS_LEN).collect()
    }
}

pub fn sanitize_note(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_NOTE_LEN {
        SmolStr::new(trimmed)
    } else {
        trimmed.chars().take(MAX_NOTE_LEN).collect()
    }
}

pub fn sanitize_tags<I, S>(tags: I) -> Vec<SmolStr>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen: AHashSet<SmolStr> = AHashSet::with_capacity(MAX_TAGS_PER_WALLET);
    let mut out = Vec::new();
    for item in tags {
        if out.len() >= MAX_TAGS_PER_WALLET {
            break;
        }
        let trimmed = item.as_ref().trim();
        if trimmed.is_empty() {
            continue;
        }
        let truncated: SmolStr = if trimmed.chars().count() <= MAX_TAG_LEN {
            SmolStr::new(trimmed)
        } else {
            trimmed.chars().take(MAX_TAG_LEN).collect()
        };
        let key = SmolStr::new(truncated.to_ascii_lowercase());
        if seen.insert(key) {
            out.push(truncated);
        }
    }
    out
}

pub fn parse_tags_csv(raw: &str) -> Vec<SmolStr> {
    sanitize_tags(raw.split(','))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewChartMode {
    #[default]
    EquityCurve,
    ActivityTimeline,
}

impl OverviewChartMode {
    pub const ALL: [Self; 2] = [Self::EquityCurve, Self::ActivityTimeline];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::EquityCurve => "widget.hyperliquid_wallet.chart_mode_equity",
            Self::ActivityTimeline => "widget.hyperliquid_wallet.chart_mode_timeline",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioRange {
    Day,
    #[default]
    Week,
    Month,
    All,
}

impl PortfolioRange {
    pub const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::All];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Day => "widget.hyperliquid_wallet.range_24h",
            Self::Week => "widget.hyperliquid_wallet.range_7d",
            Self::Month => "widget.hyperliquid_wallet.range_30d",
            Self::All => "widget.hyperliquid_wallet.range_all",
        }
    }

    pub const fn to_hl_period(self, scope: PortfolioScope) -> HyperliquidPortfolioPeriod {
        match (scope, self) {
            (PortfolioScope::Total, Self::Day) => HyperliquidPortfolioPeriod::Day,
            (PortfolioScope::Total, Self::Week) => HyperliquidPortfolioPeriod::Week,
            (PortfolioScope::Total, Self::Month) => HyperliquidPortfolioPeriod::Month,
            (PortfolioScope::Total, Self::All) => HyperliquidPortfolioPeriod::AllTime,
            (PortfolioScope::Perp, Self::Day) => HyperliquidPortfolioPeriod::PerpDay,
            (PortfolioScope::Perp, Self::Week) => HyperliquidPortfolioPeriod::PerpWeek,
            (PortfolioScope::Perp, Self::Month) => HyperliquidPortfolioPeriod::PerpMonth,
            (PortfolioScope::Perp, Self::All) => HyperliquidPortfolioPeriod::PerpAllTime,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioScope {
    #[default]
    Total,
    Perp,
}

impl PortfolioScope {
    pub const ALL: [Self; 2] = [Self::Total, Self::Perp];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Total => "widget.hyperliquid_wallet.scope_total",
            Self::Perp => "widget.hyperliquid_wallet.scope_perp",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalletSortKey {
    #[default]
    Manual,
    Equity,
    UnrealizedPnl,
    PeriodPnl,
}

impl WalletSortKey {
    pub const ALL: [Self; 4] = [
        Self::Manual,
        Self::Equity,
        Self::UnrealizedPnl,
        Self::PeriodPnl,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Manual => "widget.hyperliquid_wallet.sort_manual",
            Self::Equity => "widget.hyperliquid_wallet.sort_equity",
            Self::UnrealizedPnl => "widget.hyperliquid_wallet.sort_upnl",
            Self::PeriodPnl => "widget.hyperliquid_wallet.sort_period_pnl",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    #[default]
    Desc,
}

impl SortDirection {
    pub const fn flipped(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryWindow {
    H24,
    D7,
    #[default]
    D30,
    D90,
}

impl HistoryWindow {
    pub const ALL: [Self; 4] = [Self::H24, Self::D7, Self::D30, Self::D90];

    pub const fn duration_ms(self) -> i64 {
        match self {
            Self::H24 => 24 * MS_PER_HOUR,
            Self::D7 => 7 * MS_PER_DAY,
            Self::D30 => 30 * MS_PER_DAY,
            Self::D90 => 90 * MS_PER_DAY,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::H24 => "widget.hyperliquid_wallet.history_24h",
            Self::D7 => "widget.hyperliquid_wallet.history_7d",
            Self::D30 => "widget.hyperliquid_wallet.history_30d",
            Self::D90 => "widget.hyperliquid_wallet.history_90d",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineWindow {
    H6,
    #[default]
    H24,
    D7,
}

impl TimelineWindow {
    pub const ALL: [Self; 3] = [Self::H6, Self::H24, Self::D7];

    pub const fn duration_ms(self) -> i64 {
        match self {
            Self::H6 => 6 * MS_PER_HOUR,
            Self::H24 => 24 * MS_PER_HOUR,
            Self::D7 => 7 * MS_PER_DAY,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::H6 => "widget.hyperliquid_wallet.timeline_6h",
            Self::H24 => "widget.hyperliquid_wallet.timeline_24h",
            Self::D7 => "widget.hyperliquid_wallet.timeline_7d",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineMetric {
    #[default]
    Notional,
    RealizedPnl,
    Count,
}

impl TimelineMetric {
    pub const ALL: [Self; 3] = [Self::Notional, Self::RealizedPnl, Self::Count];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Notional => "widget.hyperliquid_wallet.timeline_metric_notional",
            Self::RealizedPnl => "widget.hyperliquid_wallet.timeline_metric_realized_pnl",
            Self::Count => "widget.hyperliquid_wallet.timeline_metric_count",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplorerProvider {
    #[default]
    Hyperliquid,
    HypurrScan,
}

impl ExplorerProvider {
    pub const ALL: [Self; 2] = [Self::Hyperliquid, Self::HypurrScan];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Hyperliquid => "widget.hyperliquid_wallet.explorer_hyperliquid",
            Self::HypurrScan => "widget.hyperliquid_wallet.explorer_hypurrscan",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_min_notional_usd")]
    pub min_notional_usd: u64,
    #[serde(default = "default_true")]
    pub large_fill: bool,
    #[serde(default = "default_true")]
    pub position_flip: bool,
    #[serde(default = "default_true")]
    pub liquidation: bool,
    #[serde(default = "default_true")]
    pub large_transfer: bool,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_notional_usd: DEFAULT_MIN_NOTIONAL_USD,
            large_fill: true,
            position_flip: true,
            liquidation: true,
            large_transfer: true,
        }
    }
}

const fn default_true() -> bool {
    true
}

const fn default_min_notional_usd() -> u64 {
    DEFAULT_MIN_NOTIONAL_USD
}

fn deserialize_evm_address<'de, D>(deserializer: D) -> Result<EvmAddress, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = SmolStr::deserialize(deserializer)?;
    normalize_wallet_address(raw.as_str()).map_err(de::Error::custom)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletEntry {
    #[serde(deserialize_with = "deserialize_evm_address")]
    pub address: EvmAddress,
    #[serde(default)]
    pub alias: SmolStr,
    #[serde(default)]
    pub note: SmolStr,
    #[serde(default)]
    pub tags: Vec<SmolStr>,
    #[serde(default)]
    pub color_index: u8,
    #[serde(default = "default_true")]
    pub alerts_enabled: bool,
}

impl WalletEntry {
    pub fn new(address: EvmAddress) -> Self {
        Self {
            address,
            alias: SmolStr::new_static(""),
            note: SmolStr::new_static(""),
            tags: Vec::new(),
            color_index: 0,
            alerts_enabled: true,
        }
    }

    pub fn sanitize(&mut self) -> bool {
        let mut changed = false;
        let clean_alias = sanitize_alias(self.alias.as_str());
        if clean_alias != self.alias {
            self.alias = clean_alias;
            changed = true;
        }
        let clean_note = sanitize_note(self.note.as_str());
        if clean_note != self.note {
            self.note = clean_note;
            changed = true;
        }
        let clean_tags = sanitize_tags(self.tags.iter().map(SmolStr::as_str));
        if clean_tags != self.tags {
            self.tags = clean_tags;
            changed = true;
        }
        let clamped_color = clamp_color_index(self.color_index);
        if clamped_color != self.color_index {
            self.color_index = clamped_color;
            changed = true;
        }
        changed
    }

    pub fn sanitized(mut self) -> Self {
        let _ = self.sanitize();
        self
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(tag))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HyperliquidWalletConfig {
    #[serde(default, deserialize_with = "deserialize_wallets")]
    pub wallets: Vec<WalletEntry>,
    #[serde(default)]
    pub overview_chart_mode: OverviewChartMode,
    #[serde(default)]
    pub portfolio_range: PortfolioRange,
    #[serde(default)]
    pub portfolio_scope: PortfolioScope,
    #[serde(default)]
    pub wallet_sort_key: WalletSortKey,
    #[serde(default)]
    pub wallet_sort_dir: SortDirection,
    #[serde(default)]
    pub tag_filter: Option<SmolStr>,
    #[serde(default)]
    pub hide_spot_dust: bool,
    #[serde(default)]
    pub privacy_mode: bool,
    #[serde(default)]
    pub history_window: HistoryWindow,
    #[serde(default)]
    pub timeline_window: TimelineWindow,
    #[serde(default)]
    pub timeline_metric: TimelineMetric,
    #[serde(default)]
    pub explorer: ExplorerProvider,
    #[serde(default)]
    pub alerts: AlertConfig,
}

impl WidgetConfig for HyperliquidWalletConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::new(2);
}

impl HyperliquidWalletConfig {
    pub fn validate_add_address(&self, raw: &str) -> Result<EvmAddress, AddressValidationError> {
        let address = normalize_wallet_address(raw)?;
        if self.wallets.iter().any(|w| w.address == address) {
            return Err(AddressValidationError::Duplicate);
        }
        if self.wallets.len() >= MAX_WALLET_ADDRESSES {
            return Err(AddressValidationError::LimitReached);
        }
        Ok(address)
    }

    pub fn entry(&self, address: EvmAddress) -> Option<&WalletEntry> {
        self.wallets.iter().find(|w| w.address == address)
    }

    pub fn entry_mut(&mut self, address: EvmAddress) -> Option<&mut WalletEntry> {
        self.wallets.iter_mut().find(|w| w.address == address)
    }

    pub fn all_tags(&self) -> Vec<SmolStr> {
        let mut seen: AHashSet<SmolStr> = AHashSet::new();
        let mut tags = Vec::new();
        for wallet in &self.wallets {
            for tag in &wallet.tags {
                let key = SmolStr::new(tag.to_ascii_lowercase());
                if seen.insert(key) {
                    tags.push(tag.clone());
                }
            }
        }
        tags.sort_unstable_by_key(|a| a.to_ascii_lowercase());
        tags
    }

    pub fn sanitize(&mut self) -> bool {
        let (cleaned, mut changed) = sanitize_wallet_entries(std::mem::take(&mut self.wallets));
        self.wallets = cleaned;
        if let Some(tag) = &self.tag_filter {
            let trimmed = tag.trim();
            if trimmed.is_empty() {
                self.tag_filter = None;
                changed = true;
            } else if trimmed != tag.as_str() {
                self.tag_filter = Some(SmolStr::new(trimmed));
                changed = true;
            }
        }
        changed
    }
}

pub fn sanitize_wallet_entries(raw: Vec<WalletEntry>) -> (Vec<WalletEntry>, bool) {
    let mut seen: AHashSet<EvmAddress> =
        AHashSet::with_capacity(raw.len().min(MAX_WALLET_ADDRESSES));
    let mut cleaned: Vec<WalletEntry> = Vec::with_capacity(raw.len().min(MAX_WALLET_ADDRESSES));
    let mut changed = false;
    for mut entry in raw {
        if cleaned.len() >= MAX_WALLET_ADDRESSES {
            changed = true;
            break;
        }
        if entry.sanitize() {
            changed = true;
        }
        if seen.insert(entry.address) {
            cleaned.push(entry);
        } else {
            changed = true;
        }
    }
    (cleaned, changed)
}

fn deserialize_wallets<'de, D>(deserializer: D) -> Result<Vec<WalletEntry>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<WalletEntry>::deserialize(deserializer)?;
    let (cleaned, _) = sanitize_wallet_entries(raw);
    Ok(cleaned)
}
