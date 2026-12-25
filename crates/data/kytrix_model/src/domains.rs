use std::{cmp::Ordering, fmt};

use data_core::time::UnixMillis;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

pub const MAX_CALENDAR_RANGE_DAYS: i64 = 93;
pub const MAX_CALENDAR_HISTORY_LIMIT: u16 = 60;
pub const DEFAULT_CALENDAR_HISTORY_LIMIT: u16 = 36;
pub const MAX_X_HANDLE_OR_URL_LEN: usize = 256;
pub const MAX_X_USERNAME_LEN: usize = 15;
pub const MAX_X_SELECTIONS: usize = 5_000;
pub const MAX_INDEX_INTRADAY_POINTS: usize = 240;
pub const MAX_INDEX_PRICE_DECIMALS: u8 = 6;
pub const MAX_INDEX_MARKET_ID_LEN: usize = 16;
pub const MAX_INDEX_CURRENCY_LEN: usize = 8;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct CalendarDate {
    pub year: i16,
    pub month: u8,
    pub day: u8,
}

impl Default for CalendarDate {
    fn default() -> Self {
        Self {
            year: 1970,
            month: 1,
            day: 1,
        }
    }
}

impl CalendarDate {
    pub const fn is_leap_year(year: i16) -> bool {
        (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
    }

    pub const fn days_in_month(year: i16, month: u8) -> u8 {
        match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if Self::is_leap_year(year) {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        }
    }

    pub const fn is_valid(self) -> bool {
        if self.year < 1970 || self.year > 2100 {
            return false;
        }
        if self.month < 1 || self.month > 12 {
            return false;
        }
        let max_day = Self::days_in_month(self.year, self.month);
        self.day >= 1 && self.day <= max_day
    }

    pub const fn to_epoch_days(self) -> Option<i64> {
        if !self.is_valid() {
            return None;
        }
        let mut y = self.year as i64;
        let m = self.month as i64;
        let d = self.day as i64;
        if m <= 2 {
            y -= 1;
        }
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some(era * 146_097 + doe - 719_468)
    }

    pub const fn days_until(self, other: Self) -> Option<i64> {
        let Some(a) = self.to_epoch_days() else {
            return None;
        };
        let Some(b) = other.to_epoch_days() else {
            return None;
        };
        Some(b - a)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NewsKind {
    #[serde(rename = "general")]
    General,
    #[serde(rename = "crypto")]
    Crypto,
    #[serde(rename = "political")]
    Political,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewsItem {
    pub id: SmolStr,
    pub kind: NewsKind,
    pub channel: Option<SmolStr>,
    pub title: Option<SmolStr>,
    pub content: SmolStr,
    pub url: Option<SmolStr>,
    pub published_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NewsEvent {
    Snapshot(Vec<NewsItem>),
    Item(NewsItem),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LocalizedLabel {
    pub en: SmolStr,
    pub zh: SmolStr,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketIndexAssetClass {
    #[default]
    EquityIndex = 0,
    Forex = 1,
    BondYield = 2,
    Commodity = 3,
    Volatility = 4,
    Crypto = 5,
    Other = 6,
}

impl MarketIndexAssetClass {
    pub const ALL: [Self; 7] = [
        Self::EquityIndex,
        Self::Forex,
        Self::BondYield,
        Self::Commodity,
        Self::Volatility,
        Self::Crypto,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EquityIndex => "equity_index",
            Self::Forex => "forex",
            Self::BondYield => "bond_yield",
            Self::Commodity => "commodity",
            Self::Volatility => "volatility",
            Self::Crypto => "crypto",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "equity_index" => Some(Self::EquityIndex),
            "forex" => Some(Self::Forex),
            "bond_yield" => Some(Self::BondYield),
            "commodity" => Some(Self::Commodity),
            "volatility" => Some(Self::Volatility),
            "crypto" => Some(Self::Crypto),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

impl fmt::Display for MarketIndexAssetClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexCategory {
    pub code: SmolStr,
    pub name: LocalizedLabel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexDefinition {
    pub code: SmolStr,
    pub category: SmolStr,
    pub name: LocalizedLabel,
    pub asset_class: MarketIndexAssetClass,
    pub price_decimals: u8,
    pub market_id: Option<SmolStr>,
    pub currency: Option<SmolStr>,
    pub featured: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MarketIndicesCatalog {
    pub revision: u64,
    pub categories: Vec<MarketIndexCategory>,
    pub indices: Vec<MarketIndexDefinition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarketIndexQuote {
    pub code: SmolStr,
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub change_pct: f64,
    pub is_trading: bool,
    pub timestamp_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarketIndexIntradayPoint {
    pub timestamp_ms: UnixMillis,
    pub price: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarketIndexIntradaySeries {
    pub code: SmolStr,
    pub prev_close_price: f64,
    pub is_previous_session: bool,
    pub points: Vec<MarketIndexIntradayPoint>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MarketIndexEvent {
    Quote(MarketIndexQuote),
    Intraday(MarketIndexIntradaySeries),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EtfAsset {
    Btc,
    Eth,
    Sol,
    Hype,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfFlowRow {
    pub date: CalendarDate,
    pub values: Vec<Option<f64>>,
    pub total: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EtfAssetTable {
    pub asset: EtfAsset,
    pub tickers: Vec<SmolStr>,
    pub rows: Vec<EtfFlowRow>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CryptoEtfSnapshot {
    pub assets: Vec<EtfAssetTable>,
    pub updated_at_ms: UnixMillis,
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CalendarImportance {
    #[default]
    Unspecified,
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarCategory {
    #[default]
    Unspecified,
    CentralBank,
    Inflation,
    Employment,
    Growth,
    Manufacturing,
    Consumer,
    Trade,
    Housing,
    Bonds,
    Confidence,
    Speech,
    Holiday,
    Other,
}

impl CalendarCategory {
    pub const ALL: [Self; 14] = [
        Self::Unspecified,
        Self::CentralBank,
        Self::Inflation,
        Self::Employment,
        Self::Growth,
        Self::Manufacturing,
        Self::Consumer,
        Self::Trade,
        Self::Housing,
        Self::Bonds,
        Self::Confidence,
        Self::Speech,
        Self::Holiday,
        Self::Other,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarPolarity {
    #[default]
    Neutral,
    HigherIsStronger,
    LowerIsStronger,
}

impl CalendarPolarity {
    pub const ALL: [Self; 3] = [Self::Neutral, Self::HigherIsStronger, Self::LowerIsStronger];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalendarMetricValue {
    pub display: SmolStr,
    pub numeric: Option<f64>,
    pub unit: Option<SmolStr>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub event_id: SmolStr,
    pub series_id: Option<SmolStr>,
    pub date: CalendarDate,
    pub seconds_of_day: Option<u32>,
    pub country_code: SmolStr,
    pub currency: Option<SmolStr>,
    pub category: CalendarCategory,
    pub name: SmolStr,
    pub importance: CalendarImportance,
    pub reference: Option<SmolStr>,
    pub actual: Option<CalendarMetricValue>,
    pub forecast: Option<CalendarMetricValue>,
    pub previous: Option<CalendarMetricValue>,
    pub revised_previous: Option<CalendarMetricValue>,
    pub polarity: CalendarPolarity,
}

pub fn compare_calendar_events(a: &CalendarEvent, b: &CalendarEvent) -> Ordering {
    a.date
        .cmp(&b.date)
        .then_with(|| a.seconds_of_day.is_some().cmp(&b.seconds_of_day.is_some()))
        .then_with(|| a.seconds_of_day.cmp(&b.seconds_of_day))
        .then_with(|| b.importance.cmp(&a.importance))
        .then_with(|| a.country_code.cmp(&b.country_code))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.event_id.cmp(&b.event_id))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EconomicCalendarSnapshot {
    pub window_start: CalendarDate,
    pub window_end: CalendarDate,
    pub events: Vec<CalendarEvent>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EconomicCalendarRange {
    pub from: CalendarDate,
    pub to: CalendarDate,
    pub events: Vec<CalendarEvent>,
    pub fetched_at_ms: UnixMillis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalendarHistoryPoint {
    pub date: CalendarDate,
    pub reference: Option<SmolStr>,
    pub actual: Option<CalendarMetricValue>,
    pub forecast: Option<CalendarMetricValue>,
    pub previous: Option<CalendarMetricValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EconomicCalendarDetail {
    pub event_id: SmolStr,
    pub series_id: Option<SmolStr>,
    pub description: Option<SmolStr>,
    pub source: Option<SmolStr>,
    pub source_url: Option<SmolStr>,
    pub history: Vec<CalendarHistoryPoint>,
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CnnIndicatorKind {
    #[default]
    MarketMomentumSp500,
    StockPriceStrength,
    StockPriceBreadth,
    PutCallOptions,
    MarketVolatilityVix,
    SafeHavenDemand,
    JunkBondDemand,
}

impl CnnIndicatorKind {
    pub const ALL: [Self; 7] = [
        Self::MarketMomentumSp500,
        Self::StockPriceStrength,
        Self::StockPriceBreadth,
        Self::PutCallOptions,
        Self::MarketVolatilityVix,
        Self::SafeHavenDemand,
        Self::JunkBondDemand,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::MarketMomentumSp500 => 0,
            Self::StockPriceStrength => 1,
            Self::StockPriceBreadth => 2,
            Self::PutCallOptions => 3,
            Self::MarketVolatilityVix => 4,
            Self::SafeHavenDemand => 5,
            Self::JunkBondDemand => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FearAndGreedHistoryPoint {
    pub date: CalendarDate,
    pub score_bps: u16,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CryptoFearAndGreedSeries {
    pub current_score_bps: u16,
    pub history: Vec<FearAndGreedHistoryPoint>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CnnIndicatorPoint {
    pub date: CalendarDate,
    pub value: f64,
    pub reference: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CnnIndicatorSeries {
    pub kind: CnnIndicatorKind,
    pub current_score_bps: u16,
    pub latest_value: Option<f64>,
    pub history: Vec<CnnIndicatorPoint>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsStocksFearAndGreedSeries {
    pub current_score_bps: u16,
    pub history: Vec<FearAndGreedHistoryPoint>,
    pub indicators: Vec<CnnIndicatorSeries>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FearAndGreedSnapshot {
    pub crypto: Option<CryptoFearAndGreedSeries>,
    pub us_stocks: Option<UsStocksFearAndGreedSeries>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WalletChain {
    Ethereum,
    Solana,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletSelection {
    pub address: SmolStr,
    pub created_at_ms: UnixMillis,
}

pub fn compare_wallet_selections(a: &WalletSelection, b: &WalletSelection) -> Ordering {
    b.created_at_ms
        .cmp(&a.created_at_ms)
        .then_with(|| a.address.cmp(&b.address))
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum WalletAssetKind {
    Native = 0,
    Erc20 = 1,
    Spl = 2,
    Internal = 3,
    Unknown = 4,
}

impl WalletAssetKind {
    pub const ALL: [Self; 5] = [
        Self::Native,
        Self::Erc20,
        Self::Spl,
        Self::Internal,
        Self::Unknown,
    ];

    pub const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum WalletTxKind {
    Transfer = 0,
    Swap = 1,
    Mint = 2,
    Burn = 3,
    Contract = 4,
    Unknown = 5,
}

impl WalletTxKind {
    pub const ALL: [Self; 6] = [
        Self::Transfer,
        Self::Swap,
        Self::Mint,
        Self::Burn,
        Self::Contract,
        Self::Unknown,
    ];

    pub const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WalletTransfer {
    pub chain: WalletChain,
    pub event_id: SmolStr,
    pub tx_hash: SmolStr,
    pub from_address: Option<SmolStr>,
    pub to_address: Option<SmolStr>,
    pub amount: SmolStr,
    pub token_symbol: SmolStr,
    pub token_address: Option<SmolStr>,
    pub token_decimals: Option<u8>,
    pub asset_kind: WalletAssetKind,
    pub tx_kind: WalletTxKind,
    pub usd_value: Option<f64>,
    pub timestamp_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XUserProfile {
    pub x_user_id: u64,
    pub username: SmolStr,
    pub display_name: SmolStr,
    pub avatar_url: SmolStr,
    pub verified: bool,
    pub revision: u64,
    pub description: SmolStr,
    pub followers_count: u64,
    pub following_count: u64,
    pub protected: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XSelectionStatus {
    Active,
    PausedByQuota,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XSelection {
    pub x_user_id: u64,
    pub status: XSelectionStatus,
    pub swaps_used_30d: u32,
    pub swaps_limit_30d: u32,
    pub created_at_ms: UnixMillis,
    pub updated_at_ms: UnixMillis,
    pub profile: Option<XUserProfile>,
}

const RESERVED_X_PATHS: [&str; 14] = [
    "home",
    "explore",
    "notifications",
    "messages",
    "i",
    "settings",
    "search",
    "compose",
    "intent",
    "login",
    "logout",
    "signup",
    "tos",
    "privacy",
];

const X_HOST_PREFIXES: [&str; 6] = [
    "x.com/",
    "www.x.com/",
    "mobile.x.com/",
    "twitter.com/",
    "www.twitter.com/",
    "mobile.twitter.com/",
];

const X_HOSTS: [&str; 6] = [
    "x.com",
    "www.x.com",
    "mobile.x.com",
    "twitter.com",
    "www.twitter.com",
    "mobile.twitter.com",
];

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = s.split_at(prefix.len());
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

pub fn parse_x_handle_or_url(raw: &str) -> Result<SmolStr, crate::error::KytrixError> {
    if raw.len() > MAX_X_HANDLE_OR_URL_LEN || raw.chars().any(char::is_control) {
        return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
    }

    let segment = if trimmed.contains("://") {
        let after_scheme = strip_ascii_prefix_ignore_case(trimmed, "https://")
            .or_else(|| strip_ascii_prefix_ignore_case(trimmed, "http://"))
            .ok_or(crate::error::KytrixError::InvalidXHandleOrUrl)?;
        let sep_idx = after_scheme
            .find(['/', '?', '#'])
            .ok_or(crate::error::KytrixError::InvalidXHandleOrUrl)?;
        let (authority, rest) = after_scheme.split_at(sep_idx);
        if !rest.starts_with('/') || authority.contains('@') {
            return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
        }
        if !X_HOSTS.iter().any(|h| authority.eq_ignore_ascii_case(h)) {
            return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
        }
        let path_only = rest[1..].split(['?', '#']).next().unwrap_or("");
        path_only
            .split('/')
            .find(|s| !s.is_empty())
            .ok_or(crate::error::KytrixError::InvalidXHandleOrUrl)?
    } else if let Some(rest) = X_HOST_PREFIXES
        .iter()
        .find_map(|prefix| strip_ascii_prefix_ignore_case(trimmed, prefix))
    {
        let path_only = rest.split(['?', '#']).next().unwrap_or("");
        path_only
            .split('/')
            .find(|s| !s.is_empty())
            .ok_or(crate::error::KytrixError::InvalidXHandleOrUrl)?
    } else {
        trimmed
    };

    let handle = segment.trim().trim_start_matches('@');
    if handle.is_empty() || handle.len() > MAX_X_USERNAME_LEN {
        return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
    }
    let mut buf = [0u8; MAX_X_USERNAME_LEN];
    for (idx, &byte) in handle.as_bytes().iter().enumerate() {
        if !(byte.is_ascii_alphanumeric() || byte == b'_') {
            return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
        }
        buf[idx] = byte.to_ascii_lowercase();
    }
    let lower_str = std::str::from_utf8(&buf[..handle.len()])
        .map_err(|_| crate::error::KytrixError::InvalidXHandleOrUrl)?;
    if RESERVED_X_PATHS.contains(&lower_str) {
        return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
    }
    Ok(SmolStr::new_inline(lower_str))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XTextSegment {
    pub text: SmolStr,
    pub url: Option<SmolStr>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XMedia {
    Image {
        image_url: SmolStr,
        width: u32,
        height: u32,
    },
    Video {
        playback_url: SmolStr,
        thumbnail_url: SmolStr,
        width: u32,
        height: u32,
    },
    Gif {
        animation_url: SmolStr,
        image_url: SmolStr,
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XPostContent {
    pub post_id: u64,
    pub timestamp_ms: UnixMillis,
    pub x_user_id: u64,
    pub text_segments: Vec<XTextSegment>,
    pub media: Vec<XMedia>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XRepostedPost {
    pub content: XPostContent,
    pub quote: Option<XPostContent>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XPostReference {
    Repost(XRepostedPost),
    Quote(XPostContent),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XPost {
    pub content: XPostContent,
    pub edit_root_id: u64,
    pub is_self_thread: bool,
    pub is_backfill: bool,
    pub stage: u8,
    pub reference: Option<XPostReference>,
}

impl XPost {
    pub const fn canonical_root_id(&self) -> u64 {
        if self.edit_root_id != 0 {
            self.edit_root_id
        } else {
            self.content.post_id
        }
    }

    pub const fn is_edited(&self) -> bool {
        self.edit_root_id != 0 && self.content.post_id != self.edit_root_id
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct XPostsBatch {
    pub posts: Vec<XPost>,
    pub profiles: Vec<XUserProfile>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XFeedEvent {
    Profile(XUserProfile),
    Post {
        post: XPost,
        profiles: Vec<XUserProfile>,
    },
}
