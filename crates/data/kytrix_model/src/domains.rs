use std::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    num::{NonZeroU8, NonZeroU32},
    ops::Deref,
};

use data_core::{
    address::WalletAddress,
    decimal::Decimal,
    time::{UnixMillis, days_in_month, is_leap_year, is_valid_ymd, ymd_to_epoch_days},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use smol_str::SmolStr;

const _: () = assert!(std::mem::size_of::<CalendarDate>() == 4);
const _: () = assert!(std::mem::size_of::<AsciiCode8>() == 9);
const _: () = assert!(std::mem::size_of::<Option<AsciiCode8>>() == 9);
const _: () = assert!(std::mem::size_of::<AsciiCode16>() == 17);
const _: () = assert!(std::mem::size_of::<Option<AsciiCode16>>() == 17);
const _: () = assert!(std::mem::size_of::<SecondOfDay>() == 4);
const _: () = assert!(std::mem::size_of::<Option<SecondOfDay>>() == 4);
const _: () = assert!(std::mem::size_of::<FiniteF64>() == 8);
const _: () = assert!(std::mem::size_of::<OptFiniteF64>() == 8);
const _: () = assert!(std::mem::size_of::<CalendarEvent>() <= 360);
const _: () = assert!(std::mem::size_of::<WalletSelection>() <= 48);
const _: () = assert!(std::mem::size_of::<XPost>() <= 96);
const _: () = assert!(std::mem::size_of::<XFeedEvent>() <= 168);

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

#[derive(Clone, Copy)]
pub struct AsciiCode8 {
    len: NonZeroU8,
    bytes: [u8; 8],
}

impl AsciiCode8 {
    pub const fn new(raw: &str) -> Option<Self> {
        let src = raw.as_bytes();
        if src.is_empty() || src.len() > 8 {
            return None;
        }
        let mut buf = [0u8; 8];
        let mut i = 0;
        while i < src.len() {
            let b = src[i];
            if b < 0x20 || b >= 0x7f {
                return None;
            }
            buf[i] = b;
            i += 1;
        }
        Some(Self {
            len: NonZeroU8::MIN.saturating_add((src.len() - 1) as u8),
            bytes: buf,
        })
    }

    pub const fn new_static(raw: &'static str) -> Self {
        match Self::new(raw) {
            Some(code) => code,
            None => panic!("invalid static AsciiCode8"),
        }
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len.get())]
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

impl Deref for AsciiCode8 {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<str> for AsciiCode8 {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for AsciiCode8 {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.bytes == other.bytes
    }
}

impl Eq for AsciiCode8 {}

impl PartialEq<&str> for AsciiCode8 {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl PartialOrd for AsciiCode8 {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AsciiCode8 {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for AsciiCode8 {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl fmt::Debug for AsciiCode8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for AsciiCode8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for AsciiCode8 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

struct AsciiCode8Visitor;

impl de::Visitor<'_> for AsciiCode8Visitor {
    type Value = AsciiCode8;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a 1..=8 byte printable ASCII code")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        AsciiCode8::new(v).ok_or_else(|| E::custom("invalid AsciiCode8"))
    }
}

impl<'de> Deserialize<'de> for AsciiCode8 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(AsciiCode8Visitor)
    }
}

#[derive(Clone, Copy)]
pub struct AsciiCode16 {
    len: NonZeroU8,
    bytes: [u8; 16],
}

impl AsciiCode16 {
    pub const fn new(raw: &str) -> Option<Self> {
        let src = raw.as_bytes();
        if src.is_empty() || src.len() > 16 {
            return None;
        }
        let mut buf = [0u8; 16];
        let mut i = 0;
        while i < src.len() {
            let b = src[i];
            if b < 0x20 || b >= 0x7f {
                return None;
            }
            buf[i] = b;
            i += 1;
        }
        Some(Self {
            len: NonZeroU8::MIN.saturating_add((src.len() - 1) as u8),
            bytes: buf,
        })
    }

    pub const fn new_static(raw: &'static str) -> Self {
        match Self::new(raw) {
            Some(code) => code,
            None => panic!("invalid static AsciiCode16"),
        }
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len.get())]
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

impl Deref for AsciiCode16 {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<str> for AsciiCode16 {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for AsciiCode16 {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.bytes == other.bytes
    }
}

impl Eq for AsciiCode16 {}

impl PartialEq<&str> for AsciiCode16 {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl PartialOrd for AsciiCode16 {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AsciiCode16 {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for AsciiCode16 {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl fmt::Debug for AsciiCode16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for AsciiCode16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for AsciiCode16 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

struct AsciiCode16Visitor;

impl de::Visitor<'_> for AsciiCode16Visitor {
    type Value = AsciiCode16;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a 1..=16 byte printable ASCII code")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        AsciiCode16::new(v).ok_or_else(|| E::custom("invalid AsciiCode16"))
    }
}

impl<'de> Deserialize<'de> for AsciiCode16 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(AsciiCode16Visitor)
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SecondOfDay(NonZeroU32);

impl SecondOfDay {
    #[inline]
    pub const fn new(seconds: u32) -> Option<Self> {
        if seconds < 86_400 {
            Some(Self(NonZeroU32::MIN.saturating_add(seconds)))
        } else {
            None
        }
    }

    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0.get() - 1
    }
}

impl Serialize for SecondOfDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.as_u32())
    }
}

impl<'de> Deserialize<'de> for SecondOfDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u32::deserialize(deserializer)?;
        Self::new(raw).ok_or_else(|| de::Error::custom("seconds_of_day must be < 86400"))
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug)]
pub struct FiniteF64(f64);

impl Default for FiniteF64 {
    fn default() -> Self {
        Self::ZERO
    }
}

impl FiniteF64 {
    pub const ZERO: Self = Self(0.0);

    #[inline]
    pub const fn new(value: f64) -> Option<Self> {
        if value.is_finite() {
            Some(Self(if value == 0.0 { 0.0 } else { value }))
        } else {
            None
        }
    }

    #[inline]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for FiniteF64 {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for FiniteF64 {}

impl PartialOrd for FiniteF64 {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FiniteF64 {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl Hash for FiniteF64 {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl Serialize for FiniteF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.0)
    }
}

impl<'de> Deserialize<'de> for FiniteF64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = f64::deserialize(deserializer)?;
        Self::new(raw).ok_or_else(|| de::Error::custom("float must be finite"))
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug)]
pub struct OptFiniteF64(f64);

impl Default for OptFiniteF64 {
    fn default() -> Self {
        Self::NONE
    }
}

impl OptFiniteF64 {
    pub const NONE: Self = Self(f64::NAN);

    #[inline]
    pub const fn some(value: f64) -> Option<Self> {
        if value.is_finite() {
            Some(Self(if value == 0.0 { 0.0 } else { value }))
        } else {
            None
        }
    }

    #[inline]
    pub const fn from_option(value: Option<f64>) -> Option<Self> {
        match value {
            Some(v) => Self::some(v),
            None => Some(Self::NONE),
        }
    }

    #[inline]
    pub const fn get(self) -> Option<f64> {
        if self.0.is_finite() {
            Some(self.0)
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_some(self) -> bool {
        self.0.is_finite()
    }

    #[inline]
    pub const fn is_none(self) -> bool {
        !self.0.is_finite()
    }
}

impl PartialEq for OptFiniteF64 {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for OptFiniteF64 {}

impl Hash for OptFiniteF64 {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl Serialize for OptFiniteF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.get() {
            Some(v) => serializer.serialize_some(&v),
            None => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for OptFiniteF64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<f64>::deserialize(deserializer)?;
        Self::from_option(raw).ok_or_else(|| de::Error::custom("optional float must be finite"))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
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
    #[inline]
    pub const fn is_leap_year(year: i16) -> bool {
        is_leap_year(year as i32)
    }

    #[inline]
    pub const fn days_in_month(year: i16, month: u8) -> u8 {
        days_in_month(year as i32, month)
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.year >= 1970
            && self.year <= 2100
            && is_valid_ymd(self.year as i32, self.month, self.day)
    }

    #[inline]
    pub const fn to_epoch_days(self) -> Option<i64> {
        if self.year < 1970 || self.year > 2100 {
            return None;
        }
        ymd_to_epoch_days(self.year as i32, self.month, self.day)
    }

    #[inline]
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

#[derive(Deserialize)]
struct RawCalendarDate {
    year: i16,
    month: u8,
    day: u8,
}

impl<'de> Deserialize<'de> for CalendarDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawCalendarDate::deserialize(deserializer)?;
        let date = Self {
            year: raw.year,
            month: raw.month,
            day: raw.day,
        };
        if date.is_valid() {
            Ok(date)
        } else {
            Err(de::Error::custom("invalid calendar date"))
        }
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

impl LocalizedLabel {
    pub fn pick(&self, is_zh: bool) -> &str {
        if is_zh && !self.zh.is_empty() {
            self.zh.as_str()
        } else {
            self.en.as_str()
        }
    }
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
        match raw.trim_ascii() {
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
    pub market_id: Option<AsciiCode16>,
    pub currency: Option<AsciiCode8>,
    pub featured: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MarketIndicesCatalog {
    pub revision: u64,
    pub categories: Vec<MarketIndexCategory>,
    pub indices: Vec<MarketIndexDefinition>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexQuote {
    pub code: SmolStr,
    pub last_price: FiniteF64,
    pub open_price: FiniteF64,
    pub high_price: FiniteF64,
    pub low_price: FiniteF64,
    pub prev_close_price: FiniteF64,
    pub change_pct: FiniteF64,
    pub is_trading: bool,
    pub timestamp_ms: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MarketIndexIntradayPoint {
    pub timestamp_ms: UnixMillis,
    pub price: FiniteF64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexIntradaySeries {
    pub code: SmolStr,
    pub prev_close_price: FiniteF64,
    pub is_previous_session: bool,
    pub points: Vec<MarketIndexIntradayPoint>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EtfFlowRow {
    pub date: CalendarDate,
    pub values: Vec<OptFiniteF64>,
    pub total: OptFiniteF64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EtfAssetTable {
    pub asset: EtfAsset,
    pub tickers: Vec<SmolStr>,
    pub rows: Vec<EtfFlowRow>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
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

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CalendarMetricValue {
    pub display: SmolStr,
    pub numeric: OptFiniteF64,
    pub unit: Option<SmolStr>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CalendarEventMetrics {
    pub actual: Option<CalendarMetricValue>,
    pub forecast: Option<CalendarMetricValue>,
    pub previous: Option<CalendarMetricValue>,
    pub revised_previous: Option<CalendarMetricValue>,
}

impl CalendarEventMetrics {
    pub const fn is_empty(&self) -> bool {
        self.actual.is_none()
            && self.forecast.is_none()
            && self.previous.is_none()
            && self.revised_previous.is_none()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub event_id: SmolStr,
    pub series_id: Option<SmolStr>,
    pub date: CalendarDate,
    pub seconds_of_day: Option<SecondOfDay>,
    pub country_code: AsciiCode16,
    pub currency: Option<AsciiCode8>,
    pub category: CalendarCategory,
    pub name: SmolStr,
    pub importance: CalendarImportance,
    pub reference: Option<SmolStr>,
    #[serde(default)]
    pub metrics: CalendarEventMetrics,
    pub polarity: CalendarPolarity,
}

impl CalendarEvent {
    #[inline]
    pub fn actual(&self) -> Option<&CalendarMetricValue> {
        self.metrics.actual.as_ref()
    }

    #[inline]
    pub fn forecast(&self) -> Option<&CalendarMetricValue> {
        self.metrics.forecast.as_ref()
    }

    #[inline]
    pub fn previous(&self) -> Option<&CalendarMetricValue> {
        self.metrics.previous.as_ref()
    }

    #[inline]
    pub fn revised_previous(&self) -> Option<&CalendarMetricValue> {
        self.metrics.revised_previous.as_ref()
    }
}

pub fn compare_calendar_events(a: &CalendarEvent, b: &CalendarEvent) -> Ordering {
    a.date
        .cmp(&b.date)
        .then_with(|| a.seconds_of_day.cmp(&b.seconds_of_day))
        .then_with(|| b.importance.cmp(&a.importance))
        .then_with(|| a.country_code.cmp(&b.country_code))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.event_id.cmp(&b.event_id))
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EconomicCalendarSnapshot {
    pub window_start: CalendarDate,
    pub window_end: CalendarDate,
    pub events: Vec<CalendarEvent>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EconomicCalendarRange {
    pub from: CalendarDate,
    pub to: CalendarDate,
    pub events: Vec<CalendarEvent>,
    pub fetched_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CalendarHistoryPoint {
    pub date: CalendarDate,
    pub reference: Option<SmolStr>,
    pub actual: Option<CalendarMetricValue>,
    pub forecast: Option<CalendarMetricValue>,
    pub previous: Option<CalendarMetricValue>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CnnIndicatorPoint {
    pub date: CalendarDate,
    pub value: FiniteF64,
    pub reference: OptFiniteF64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CnnIndicatorSeries {
    pub kind: CnnIndicatorKind,
    pub current_score_bps: u16,
    pub latest_value: OptFiniteF64,
    pub history: Vec<CnnIndicatorPoint>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsStocksFearAndGreedSeries {
    pub current_score_bps: u16,
    pub history: Vec<FearAndGreedHistoryPoint>,
    pub indicators: Vec<CnnIndicatorSeries>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WalletSelection {
    pub address: WalletAddress,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletTransfer {
    pub chain: WalletChain,
    pub event_id: SmolStr,
    pub tx_hash: SmolStr,
    pub from_address: Option<WalletAddress>,
    pub to_address: Option<WalletAddress>,
    pub amount: Decimal,
    pub token_symbol: SmolStr,
    pub token_address: Option<WalletAddress>,
    pub token_decimals: Option<u8>,
    pub asset_kind: WalletAssetKind,
    pub tx_kind: WalletTxKind,
    pub usd_value: Option<Decimal>,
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
    if raw.len() > MAX_X_HANDLE_OR_URL_LEN
        || (if raw.is_ascii() {
            raw.bytes().any(|b| b < 0x20 || b == 0x7f)
        } else {
            raw.chars().any(char::is_control)
        })
    {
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
        if !rest.starts_with('/') {
            return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
        }
        if !X_HOSTS.iter().any(|h| authority.eq_ignore_ascii_case(h)) {
            return Err(crate::error::KytrixError::InvalidXHandleOrUrl);
        }
        let path_only = rest[1..].split(['?', '#']).next().unwrap_or("");
        path_only
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(crate::error::KytrixError::InvalidXHandleOrUrl)?
    } else if let Some(rest) = X_HOST_PREFIXES
        .iter()
        .find_map(|prefix| strip_ascii_prefix_ignore_case(trimmed, prefix))
    {
        let path_only = rest.split(['?', '#']).next().unwrap_or("");
        path_only
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(crate::error::KytrixError::InvalidXHandleOrUrl)?
    } else {
        trimmed
    };

    let handle = segment.strip_prefix('@').unwrap_or(segment);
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
    pub reference: Option<Box<XPostReference>>,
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
