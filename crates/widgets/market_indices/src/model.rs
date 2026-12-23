use std::{collections::VecDeque, fmt, sync::Arc};

use ahash::{AHashMap, AHashSet};
use data_core::{error::LocalizedError as _, stream::StreamCloseReason, time::UnixMillis};
use i18n::{locale::Locale, t};
use kytrix_model::{
    calendar::{CompiledMarketCalendar, DayOverrideKind, MarketSessionKind},
    domains::{
        LocalizedLabel, MAX_INDEX_CURRENCY_LEN, MAX_INDEX_INTRADAY_POINTS, MAX_INDEX_MARKET_ID_LEN,
        MAX_INDEX_PRICE_DECIMALS, MarketIndexAssetClass, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote as ModelMarketIndexQuote,
        MarketIndicesCatalog as ModelMarketIndicesCatalog,
    },
    error::KytrixError,
    session::SessionEntitlements,
};
use serde::{Deserialize, Deserializer, Serialize};
use smol_str::SmolStr;
use thiserror::Error;
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

use crate::clock::now_timestamp;

pub const MAX_SELECTED_INDICES: usize = 256;
pub const MAX_MANIFEST_CATEGORIES: usize = 256;
pub const MAX_MANIFEST_INDICES: usize = 4_096;
pub const MAX_CODE_CHARS: usize = 64;
pub const MAX_NAME_CHARS: usize = 120;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct MarketIndexTopic(SmolStr);

impl MarketIndexTopic {
    pub fn code(&self) -> &str {
        self.0.as_str()
    }

    pub fn as_smol_str(&self) -> &SmolStr {
        &self.0
    }

    pub fn from_code(code: &str) -> Option<Self> {
        (!code.is_empty()
            && code.len() <= MAX_CODE_CHARS
            && code.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| Self(SmolStr::new(code)))
    }
}

impl<'de> Deserialize<'de> for MarketIndexTopic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let code = SmolStr::deserialize(deserializer)?;
        Self::from_code(code.as_str()).ok_or_else(|| {
            serde::de::Error::custom(
                "index code must be 1 to 64 ASCII graphic characters without whitespace",
            )
        })
    }
}

impl fmt::Display for MarketIndexTopic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MarketIndicesDataError {
    #[error("the selection holds more than {limit} indices")]
    SelectionCapacity { limit: usize },
    #[error("the manifest holds more than {limit} entries")]
    ManifestCapacity { limit: usize },
    #[error("invalid index data: {0}")]
    Invalid(MarketIndicesInvalidReason),
}

impl MarketIndicesDataError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::SelectionCapacity { .. } => "selection_capacity",
            Self::ManifestCapacity { .. } => "manifest_capacity",
            Self::Invalid(reason) => reason.code(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::SelectionCapacity { limit } => t!(
                translate,
                "error.market_indices.selection_capacity",
                limit = limit
            ),
            Self::ManifestCapacity { limit } => t!(
                translate,
                "error.market_indices.manifest_too_large",
                limit = limit
            ),
            Self::Invalid(reason) => reason.localized_message(lang),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MarketIndicesInvalidReason {
    #[error("the manifest carries an invalid code")]
    InvalidCode,
    #[error("the manifest repeats the category {code}")]
    DuplicateCategory { code: SmolStr },
    #[error("the manifest repeats the index {code}")]
    DuplicateMarketIndex { code: SmolStr },
    #[error("index {index} references the undefined category {category}")]
    UnknownCategory { index: SmolStr, category: SmolStr },
    #[error("a name must be 1 to {MAX_NAME_CHARS} characters without surrounding whitespace")]
    NameFormat,
    #[error("invalid index metadata for {code}")]
    InvalidMetadata { code: SmolStr },
}

impl MarketIndicesInvalidReason {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidCode => "invalid_code",
            Self::DuplicateCategory { .. } => "duplicate_category",
            Self::DuplicateMarketIndex { .. } => "duplicate_index",
            Self::UnknownCategory { .. } => "unknown_category",
            Self::NameFormat => "name_format",
            Self::InvalidMetadata { .. } => "invalid_metadata",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::InvalidCode | Self::InvalidMetadata { .. } => {
                lang.text("error.market_indices.invalid_code")
            }
            Self::DuplicateCategory { code } => t!(
                translate,
                "error.market_indices.duplicate_category",
                code = code
            ),
            Self::DuplicateMarketIndex { code } => t!(
                translate,
                "error.market_indices.duplicate_index",
                code = code
            ),
            Self::UnknownCategory { index, category } => t!(
                translate,
                "error.market_indices.unknown_category",
                index = index,
                category = category
            ),
            Self::NameFormat => t!(
                translate,
                "error.market_indices.name_format",
                limit = MAX_NAME_CHARS
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum MarketIndicesError {
    #[error("the current account is not entitled to Market Indices")]
    EntitlementRequired,
    #[error("the Market Indices service is unavailable")]
    Unavailable,
    #[error("the selection exceeds the market index limit")]
    IndexLimit { limit: Option<u32> },
    #[error("the Market Indices service request failed: {0}")]
    Service(KytrixError),
    #[error("the Market Indices stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the Market Indices data was invalid: {0}")]
    Data(#[from] MarketIndicesDataError),
}

impl MarketIndicesError {
    pub fn from_service(error: KytrixError, limit: Option<u32>) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            KytrixError::QuotaExceeded => Self::IndexLimit { limit },
            other => Self::Service(other),
        }
    }

    pub fn from_stream_closed(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(self, Self::EntitlementRequired)
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::IndexLimit { .. } => "index_limit",
            Self::Data(data) => data.code(),
            Self::Service(service) => service.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        match self {
            Self::EntitlementRequired => lang.text("error.kytrix.server_entitlement_required"),
            Self::Unavailable => lang.text("error.kytrix.closed"),
            Self::IndexLimit { limit: Some(limit) } => {
                if *limit == 1 {
                    t!(
                        translate,
                        "error.market_indices.index_limit_one",
                        limit = limit
                    )
                } else {
                    t!(translate, "error.market_indices.index_limit", limit = limit)
                }
            }
            Self::IndexLimit { limit: None } => {
                lang.text("error.market_indices.index_limit_unknown")
            }
            Self::Data(data) => data.localized_message(lang),
            Self::Service(service) => lang.text(service.i18n_key()),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct LocalizedMarketIndexName {
    #[serde(rename = "en")]
    pub en: SmolStr,
    #[serde(rename = "zh")]
    pub zh: SmolStr,
}

impl LocalizedMarketIndexName {
    pub fn new(en: SmolStr, zh: SmolStr) -> Result<Self, MarketIndicesDataError> {
        let name = Self { en, zh };
        name.validate()?;
        Ok(name)
    }

    pub fn get(&self, language: Locale) -> &str {
        match language {
            Locale::ZhCn => &self.zh,
            Locale::En => &self.en,
        }
    }

    pub fn validate(&self) -> Result<(), MarketIndicesDataError> {
        validate_name(&self.en)?;
        validate_name(&self.zh)
    }
}

impl<'de> Deserialize<'de> for LocalizedMarketIndexName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "en")]
            en: SmolStr,
            #[serde(rename = "zh")]
            zh: SmolStr,
        }

        let wire = Wire::deserialize(deserializer)?;
        let name = Self {
            en: wire.en,
            zh: wire.zh,
        };
        name.validate().map_err(serde::de::Error::custom)?;
        Ok(name)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct SelectedMarketIndex {
    #[serde(rename = "topic")]
    pub topic: MarketIndexTopic,
    #[serde(rename = "name")]
    pub name: LocalizedMarketIndexName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexCategory {
    pub code: SmolStr,
    pub name: LocalizedMarketIndexName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketIndexDescriptor {
    pub index: SelectedMarketIndex,
    pub category: SmolStr,
    pub asset_class: MarketIndexAssetClass,
    pub price_decimals: u8,
    pub market_id: Option<SmolStr>,
    pub currency: Option<SmolStr>,
    pub featured: bool,
}

#[derive(Debug)]
struct CatalogIndex {
    topic_to_idx: AHashMap<MarketIndexTopic, usize>,
    cat_code_to_idx: AHashMap<SmolStr, usize>,
    index_cat_idx: Box<[Option<usize>]>,
    cat_indices: Box<[Box<[usize]>]>,
    featured_count: usize,
    search_blobs_lower: Box<[String]>,
}

impl CatalogIndex {
    fn build(categories: &[MarketIndexCategory], indices: &[MarketIndexDescriptor]) -> Self {
        let mut cat_code_to_idx = AHashMap::with_capacity(categories.len());
        let mut cat_names_lower = Vec::with_capacity(categories.len());
        for (i, c) in categories.iter().enumerate() {
            cat_code_to_idx.insert(c.code.clone(), i);
            cat_names_lower.push((c.name.en.to_lowercase(), c.name.zh.to_lowercase()));
        }

        let mut cat_buckets: Vec<Vec<usize>> = vec![Vec::new(); categories.len()];
        let mut topic_to_idx = AHashMap::with_capacity(indices.len());
        let mut index_cat_idx = Vec::with_capacity(indices.len());
        let mut search_blobs_lower = Vec::with_capacity(indices.len());
        let mut featured_count = 0usize;

        for (idx, desc) in indices.iter().enumerate() {
            topic_to_idx.insert(desc.index.topic.clone(), idx);
            if desc.featured {
                featured_count += 1;
            }
            let cidx = cat_code_to_idx.get(&desc.category).copied();
            index_cat_idx.push(cidx);
            if let Some(ci) = cidx {
                cat_buckets[ci].push(idx);
            }

            let mut blob = String::with_capacity(
                desc.index.topic.code().len()
                    + desc.index.name.en.len()
                    + desc.index.name.zh.len()
                    + desc.category.len()
                    + 32,
            );
            blob.push_str(&desc.index.topic.code().to_ascii_lowercase());
            blob.push('\0');
            blob.push_str(&desc.index.name.en.to_lowercase());
            blob.push('\0');
            blob.push_str(&desc.index.name.zh.to_lowercase());
            blob.push('\0');
            blob.push_str(&desc.category.to_lowercase());
            if let Some(ci) = cidx {
                let (ref en_l, ref zh_l) = cat_names_lower[ci];
                blob.push('\0');
                blob.push_str(en_l);
                blob.push('\0');
                blob.push_str(zh_l);
            }
            search_blobs_lower.push(blob);
        }

        let cat_indices = cat_buckets
            .into_iter()
            .map(Vec::into_boxed_slice)
            .collect::<Vec<_>>()
            .into_boxed_slice();

        Self {
            topic_to_idx,
            cat_code_to_idx,
            index_cat_idx: index_cat_idx.into_boxed_slice(),
            cat_indices,
            featured_count,
            search_blobs_lower: search_blobs_lower.into_boxed_slice(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct MarketIndicesCatalog {
    pub revision: u64,
    pub categories: Arc<[MarketIndexCategory]>,
    pub indices: Arc<[MarketIndexDescriptor]>,
    index: Arc<CatalogIndex>,
}

impl PartialEq for MarketIndicesCatalog {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.categories == other.categories
            && self.indices == other.indices
    }
}

impl Eq for MarketIndicesCatalog {}

impl MarketIndicesCatalog {
    pub fn new(
        revision: u64,
        categories: Arc<[MarketIndexCategory]>,
        indices: Arc<[MarketIndexDescriptor]>,
    ) -> Self {
        let index = Arc::new(CatalogIndex::build(&categories, &indices));
        Self {
            revision,
            categories,
            indices,
            index,
        }
    }

    pub fn index_of(&self, topic: &MarketIndexTopic) -> Option<usize> {
        self.index.topic_to_idx.get(topic).copied()
    }

    pub fn descriptor_of(&self, topic: &MarketIndexTopic) -> Option<&MarketIndexDescriptor> {
        self.index_of(topic).and_then(|i| self.indices.get(i))
    }

    pub fn category_of(&self, topic: &MarketIndexTopic) -> Option<&str> {
        self.descriptor_of(topic)
            .map(|descriptor| descriptor.category.as_str())
    }

    pub fn category_index_of(&self, code: &str) -> Option<usize> {
        self.index.cat_code_to_idx.get(code).copied()
    }

    pub fn category_idx_for_index(&self, index_pos: usize) -> Option<usize> {
        self.index.index_cat_idx.get(index_pos).copied().flatten()
    }

    pub fn category_name_of(&self, code: &str, locale: Locale) -> Option<&str> {
        self.category_index_of(code)
            .and_then(|i| self.categories.get(i))
            .map(|c| c.name.get(locale))
    }

    pub fn category_name_by_index(&self, cat_idx: usize, locale: Locale) -> Option<&str> {
        self.categories.get(cat_idx).map(|c| c.name.get(locale))
    }

    pub fn category_indices(&self, cat_idx: usize) -> &[usize] {
        self.index.cat_indices.get(cat_idx).map_or(&[], Box::as_ref)
    }

    pub fn featured_count(&self) -> usize {
        self.index.featured_count
    }

    pub fn index_matches_lower_query(&self, index_pos: usize, needle_lower: &str) -> bool {
        if needle_lower.is_empty() {
            return true;
        }
        if needle_lower.as_bytes().contains(&0) {
            let Some(desc) = self.indices.get(index_pos) else {
                return false;
            };
            let cat_obj = self
                .category_idx_for_index(index_pos)
                .and_then(|ci| self.categories.get(ci));
            return descriptor_matches_query(desc, cat_obj, needle_lower);
        }
        self.index
            .search_blobs_lower
            .get(index_pos)
            .is_some_and(|blob| blob.contains(needle_lower))
    }

    pub fn featured_indices(&self, limit: usize) -> Vec<SelectedMarketIndex> {
        let mut out = Vec::with_capacity(limit.min(self.indices.len()));
        for desc in self.indices.iter() {
            if desc.featured {
                out.push(desc.index.clone());
                if out.len() >= limit {
                    return out;
                }
            }
        }
        if out.is_empty() {
            for desc in self.indices.iter().take(limit) {
                out.push(desc.index.clone());
            }
        }
        out
    }

    pub fn selected_count_in_category(
        &self,
        category: &str,
        selected: &AHashSet<MarketIndexTopic>,
    ) -> usize {
        let Some(cat_idx) = self.category_index_of(category) else {
            return 0;
        };
        self.category_indices(cat_idx)
            .iter()
            .filter(|&&idx| {
                self.indices
                    .get(idx)
                    .is_some_and(|d| selected.contains(&d.index.topic))
            })
            .count()
    }
}

pub fn descriptor_matches_query(
    descriptor: &MarketIndexDescriptor,
    cat_name: Option<&MarketIndexCategory>,
    needle_lower: &str,
) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let idx = &descriptor.index;
    if contains_ascii_or_unicode_icase(idx.topic.code(), needle_lower)
        || contains_ascii_or_unicode_icase(idx.name.en.as_str(), needle_lower)
        || contains_ascii_or_unicode_icase(idx.name.zh.as_str(), needle_lower)
        || contains_ascii_or_unicode_icase(descriptor.category.as_str(), needle_lower)
    {
        return true;
    }
    if let Some(cat) = cat_name {
        return contains_ascii_or_unicode_icase(cat.name.en.as_str(), needle_lower)
            || contains_ascii_or_unicode_icase(cat.name.zh.as_str(), needle_lower);
    }
    false
}

fn contains_ascii_or_unicode_icase(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        return hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb));
    }
    haystack.to_lowercase().contains(needle_lower)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MarketIndexDirection {
    Down,
    Flat,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarketIndexQuote {
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub change_pct: f64,
    pub is_trading: bool,
    pub timestamp: UnixMillis,
}

impl MarketIndexQuote {
    pub fn baseline_price(self, asset_class: MarketIndexAssetClass) -> Option<f64> {
        match asset_class {
            MarketIndexAssetClass::BondYield => {
                if self.prev_close_price.is_finite() {
                    Some(self.prev_close_price)
                } else if self.open_price.is_finite() {
                    Some(self.open_price)
                } else {
                    None
                }
            }
            _ => {
                if self.prev_close_price.is_finite() && self.prev_close_price > 0.0 {
                    Some(self.prev_close_price)
                } else if self.open_price.is_finite() && self.open_price > 0.0 {
                    Some(self.open_price)
                } else {
                    None
                }
            }
        }
    }

    pub fn change(self, asset_class: MarketIndexAssetClass) -> f64 {
        let Some(baseline) = self.baseline_price(asset_class) else {
            return 0.0;
        };
        let delta = self.last_price - baseline;
        if delta.is_finite() { delta } else { 0.0 }
    }

    pub fn bond_yield_bps(self) -> Option<f64> {
        let baseline = self.baseline_price(MarketIndexAssetClass::BondYield)?;
        let bps = (self.last_price - baseline) * 100.0;
        bps.is_finite().then_some(bps)
    }

    pub fn change_percent(self) -> Option<f64> {
        (self.change_pct.is_finite()
            && (self.prev_close_price != 0.0 || self.open_price != 0.0 || self.change_pct != 0.0))
            .then_some(self.change_pct)
    }

    pub fn open_gap(self, asset_class: MarketIndexAssetClass) -> Option<f64> {
        let prev_ok = match asset_class {
            MarketIndexAssetClass::BondYield => {
                self.prev_close_price.is_finite() && self.open_price.is_finite()
            }
            _ => {
                self.prev_close_price.is_finite()
                    && self.prev_close_price > 0.0
                    && self.open_price.is_finite()
                    && self.open_price > 0.0
            }
        };
        prev_ok.then_some(self.open_price - self.prev_close_price)
    }

    pub fn open_gap_percent(self, asset_class: MarketIndexAssetClass) -> Option<f64> {
        let gap = self.open_gap(asset_class)?;
        let denom = self.prev_close_price.abs();
        (denom > 1e-12).then_some((gap / denom) * 100.0)
    }

    pub fn intraday_amplitude_pct(self, asset_class: MarketIndexAssetClass) -> Option<f64> {
        if !(self.high_price.is_finite() && self.low_price.is_finite())
            || self.high_price < self.low_price
        {
            return None;
        }
        let span = self.high_price - self.low_price;
        match asset_class {
            MarketIndexAssetClass::BondYield => Some(span * 100.0),
            _ => {
                let baseline = self.baseline_price(asset_class)?;
                let denom = baseline.abs();
                (denom > 1e-12).then_some((span / denom) * 100.0)
            }
        }
    }

    pub fn range_position(self) -> Option<f64> {
        if !(self.high_price.is_finite()
            && self.low_price.is_finite()
            && self.last_price.is_finite())
        {
            return None;
        }
        let span = self.high_price - self.low_price;
        if !(span.is_finite() && span > 1e-12) {
            return Some(0.5);
        }
        Some(((self.last_price - self.low_price) / span).clamp(0.0, 1.0))
    }

    pub fn prev_close_range_position(self) -> Option<f64> {
        if !(self.high_price.is_finite()
            && self.low_price.is_finite()
            && self.prev_close_price.is_finite())
        {
            return None;
        }
        let span = self.high_price - self.low_price;
        if !(span.is_finite() && span > 1e-12) {
            return None;
        }
        let pos = (self.prev_close_price - self.low_price) / span;
        (0.0..=1.0).contains(&pos).then_some(pos)
    }

    pub fn direction(self, asset_class: MarketIndexAssetClass) -> MarketIndexDirection {
        let delta = self.change(asset_class);
        if delta < -1e-12 {
            MarketIndexDirection::Down
        } else if delta > 1e-12 {
            MarketIndexDirection::Up
        } else if self.change_pct < -1e-9 {
            MarketIndexDirection::Down
        } else if self.change_pct > 1e-9 {
            MarketIndexDirection::Up
        } else {
            MarketIndexDirection::Flat
        }
    }

    pub fn from_wire(tick: &ModelMarketIndexQuote) -> Option<Self> {
        if !(tick.last_price.is_finite()
            && tick.open_price.is_finite()
            && tick.high_price.is_finite()
            && tick.low_price.is_finite()
            && tick.prev_close_price.is_finite()
            && tick.change_pct.is_finite())
        {
            return None;
        }
        Some(Self {
            last_price: tick.last_price,
            open_price: tick.open_price,
            high_price: tick.high_price,
            low_price: tick.low_price,
            prev_close_price: tick.prev_close_price,
            change_pct: tick.change_pct,
            is_trading: tick.is_trading,
            timestamp: tick.timestamp_ms,
        })
    }
}

pub const fn intraday_bucket_duration_ms(asset_class: MarketIndexAssetClass) -> i64 {
    match asset_class {
        MarketIndexAssetClass::EquityIndex
        | MarketIndexAssetClass::Volatility
        | MarketIndexAssetClass::Other => 120_000,
        MarketIndexAssetClass::Forex
        | MarketIndexAssetClass::BondYield
        | MarketIndexAssetClass::Commodity
        | MarketIndexAssetClass::Crypto => 300_000,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntradayBuffer {
    pub prev_close_price: f64,
    pub is_previous_session: bool,
    pub asset_class: MarketIndexAssetClass,
    points: VecDeque<MarketIndexIntradayPoint>,
    min_price: f64,
    max_price: f64,
    version: u64,
}

impl Default for IntradayBuffer {
    fn default() -> Self {
        Self::new(MarketIndexAssetClass::EquityIndex)
    }
}

impl IntradayBuffer {
    pub fn new(asset_class: MarketIndexAssetClass) -> Self {
        Self {
            prev_close_price: 0.0,
            is_previous_session: false,
            asset_class,
            points: VecDeque::new(),
            min_price: f64::INFINITY,
            max_price: f64::NEG_INFINITY,
            version: 0,
        }
    }

    pub fn points(&self) -> &VecDeque<MarketIndexIntradayPoint> {
        &self.points
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    pub fn min_max(&self) -> Option<(f64, f64)> {
        if self.points.is_empty() || !self.min_price.is_finite() || !self.max_price.is_finite() {
            None
        } else {
            Some((self.min_price, self.max_price))
        }
    }

    pub fn apply_series(
        &mut self,
        series: &MarketIndexIntradaySeries,
        asset_class: MarketIndexAssetClass,
    ) {
        self.asset_class = asset_class;
        self.prev_close_price = if series.prev_close_price.is_finite() {
            series.prev_close_price
        } else {
            0.0
        };
        self.is_previous_session = series.is_previous_session;
        self.points.clear();
        let start = series
            .points
            .len()
            .saturating_sub(MAX_INDEX_INTRADAY_POINTS);
        for pt in &series.points[start..] {
            if pt.price.is_finite() && pt.timestamp_ms.as_i64() > 0 {
                self.points.push_back(*pt);
            }
        }
        self.recompute_extrema();
        self.version = self.version.wrapping_add(1);
    }

    pub fn ingest_quote(
        &mut self,
        quote: &MarketIndexQuote,
        asset_class: MarketIndexAssetClass,
    ) -> bool {
        if !quote.last_price.is_finite() || quote.timestamp.as_i64() <= 0 {
            return false;
        }
        self.asset_class = asset_class;
        let bucket_ms = intraday_bucket_duration_ms(asset_class);
        let raw_ts = quote.timestamp.as_i64();
        let bucket_raw = (raw_ts / bucket_ms) * bucket_ms;
        let Some(bucket_ts) = UnixMillis::new(bucket_raw.max(1)) else {
            return false;
        };
        let point = MarketIndexIntradayPoint {
            timestamp_ms: bucket_ts,
            price: quote.last_price,
        };

        let rollover = quote.is_trading
            && !self.points.is_empty()
            && quote.prev_close_price.is_finite()
            && (quote.prev_close_price - self.prev_close_price).abs() > 1e-9;

        if rollover {
            self.points.clear();
            self.prev_close_price = quote.prev_close_price;
            self.is_previous_session = false;
            self.points.push_back(point);
            self.min_price = point.price;
            self.max_price = point.price;
            self.version = self.version.wrapping_add(1);
            return true;
        }

        if quote.is_trading {
            self.is_previous_session = false;
            if quote.prev_close_price.is_finite()
                && (self.points.is_empty() || self.prev_close_price == 0.0)
            {
                self.prev_close_price = quote.prev_close_price;
            }
            if let Some(back) = self.points.back_mut() {
                let back_ms = back.timestamp_ms.as_i64();
                if bucket_ts.as_i64() == back_ms {
                    if (back.price - point.price).abs() <= f64::EPSILON {
                        return false;
                    }
                    let old_price = back.price;
                    back.price = point.price;
                    if (old_price - self.min_price).abs() <= f64::EPSILON
                        || (old_price - self.max_price).abs() <= f64::EPSILON
                    {
                        self.recompute_extrema();
                    } else {
                        self.min_price = self.min_price.min(point.price);
                        self.max_price = self.max_price.max(point.price);
                    }
                    self.version = self.version.wrapping_add(1);
                    return true;
                }
                if bucket_ts.as_i64() < back_ms {
                    return false;
                }
            }
            if self.points.len() >= MAX_INDEX_INTRADAY_POINTS
                && let Some(evicted) = self.points.pop_front()
                && ((evicted.price - self.min_price).abs() <= f64::EPSILON
                    || (evicted.price - self.max_price).abs() <= f64::EPSILON)
            {
                self.points.push_back(point);
                self.recompute_extrema();
                self.version = self.version.wrapping_add(1);
                return true;
            }
            self.points.push_back(point);
            if self.points.len() == 1 {
                self.min_price = point.price;
                self.max_price = point.price;
            } else {
                self.min_price = self.min_price.min(point.price);
                self.max_price = self.max_price.max(point.price);
            }
            self.version = self.version.wrapping_add(1);
            return true;
        }

        if self.points.is_empty() {
            if quote.prev_close_price.is_finite() {
                self.prev_close_price = quote.prev_close_price;
            }
            self.is_previous_session = true;
            self.points.push_back(MarketIndexIntradayPoint {
                timestamp_ms: quote.timestamp,
                price: quote.last_price,
            });
            self.min_price = quote.last_price;
            self.max_price = quote.last_price;
            self.version = self.version.wrapping_add(1);
            return true;
        }

        if !self.is_previous_session {
            self.is_previous_session = true;
            self.version = self.version.wrapping_add(1);
            return true;
        }
        false
    }

    pub fn to_wire_series(&self, code: &str) -> MarketIndexIntradaySeries {
        MarketIndexIntradaySeries {
            code: SmolStr::new(code),
            prev_close_price: self.prev_close_price,
            is_previous_session: self.is_previous_session,
            points: self.points.iter().copied().collect(),
        }
    }

    fn recompute_extrema(&mut self) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for pt in &self.points {
            if pt.price < lo {
                lo = pt.price;
            }
            if pt.price > hi {
                hi = pt.price;
            }
        }
        self.min_price = lo;
        self.max_price = hi;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedSessionState {
    pub session_kind: MarketSessionKind,
    pub is_open_like: bool,
    pub next_status: Option<MarketSessionKind>,
    pub seconds_until_next: Option<u64>,
    pub override_kind: Option<DayOverrideKind>,
    pub override_reason: Option<LocalizedLabel>,
    pub local_hhmm: Option<(u8, u8)>,
    pub tz_abbr: Option<SmolStr>,
    pub has_calendar: bool,
}

impl ResolvedSessionState {
    pub fn from_quote_only(is_trading: bool) -> Self {
        Self {
            session_kind: if is_trading {
                MarketSessionKind::Open
            } else {
                MarketSessionKind::Closed
            },
            is_open_like: is_trading,
            next_status: None,
            seconds_until_next: None,
            override_kind: None,
            override_reason: None,
            local_hhmm: None,
            tz_abbr: None,
            has_calendar: false,
        }
    }
}

pub fn resolve_session_state(
    calendar: Option<&CompiledMarketCalendar>,
    market_id: Option<&str>,
    quote_is_trading: Option<bool>,
    now_ms: UnixMillis,
) -> ResolvedSessionState {
    let fallback_trading = quote_is_trading.unwrap_or(false);
    let Some(cal) = calendar else {
        return ResolvedSessionState::from_quote_only(fallback_trading);
    };
    let Some(mic) = market_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return ResolvedSessionState::from_quote_only(fallback_trading);
    };
    let Some(market_idx) = cal.market_index(mic) else {
        return ResolvedSessionState::from_quote_only(fallback_trading);
    };

    let eval = cal.evaluate_market(market_idx, now_timestamp(now_ms));
    let session_kind = if quote_is_trading == Some(true) && eval.status == MarketSessionKind::Closed
    {
        MarketSessionKind::Open
    } else {
        eval.status
    };
    let is_open_like =
        quote_is_trading == Some(true) || !matches!(eval.status, MarketSessionKind::Closed);

    ResolvedSessionState {
        session_kind,
        is_open_like,
        next_status: eval.next_status,
        seconds_until_next: eval.seconds_until_next,
        override_kind: eval.override_kind,
        override_reason: eval
            .override_reason
            .map(|r| LocalizedLabel { en: r.en, zh: r.zh }),
        local_hhmm: Some((eval.local_hour, eval.local_minute)),
        tz_abbr: Some(eval.tz_abbr),
        has_calendar: true,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarketIndicesWarm {
    pub account_id: SmolStr,
    pub catalog: Option<MarketIndicesCatalog>,
    pub limit: Option<u32>,
    pub quotes: AHashMap<MarketIndexTopic, MarketIndexQuote>,
    pub intraday: AHashMap<MarketIndexTopic, MarketIndexIntradaySeries>,
    pub selection_topics: Vec<MarketIndexTopic>,
}

pub fn prepare_catalog(
    manifest: ModelMarketIndicesCatalog,
) -> Result<MarketIndicesCatalog, MarketIndicesDataError> {
    if manifest.categories.len() > MAX_MANIFEST_CATEGORIES {
        return Err(MarketIndicesDataError::ManifestCapacity {
            limit: MAX_MANIFEST_CATEGORIES,
        });
    }
    if manifest.indices.len() > MAX_MANIFEST_INDICES {
        return Err(MarketIndicesDataError::ManifestCapacity {
            limit: MAX_MANIFEST_INDICES,
        });
    }

    let mut category_codes = AHashSet::with_capacity(manifest.categories.len());
    let mut categories = Vec::with_capacity(manifest.categories.len());
    for category in manifest.categories {
        let code = validate_code(category.code.as_str())?;
        if !category_codes.insert(code.clone()) {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::DuplicateCategory { code },
            ));
        }
        categories.push(MarketIndexCategory {
            code,
            name: parse_name(category.name)?,
        });
    }

    let mut index_codes = AHashSet::with_capacity(manifest.indices.len());
    let mut indices = Vec::with_capacity(manifest.indices.len());
    for index in manifest.indices {
        let topic = MarketIndexTopic::from_code(index.code.as_str()).ok_or(
            MarketIndicesDataError::Invalid(MarketIndicesInvalidReason::InvalidCode),
        )?;
        if !index_codes.insert(topic.clone()) {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::DuplicateMarketIndex {
                    code: topic.as_smol_str().clone(),
                },
            ));
        }
        let category = validate_code(index.category.as_str())?;
        if !category_codes.contains(&category) {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::UnknownCategory {
                    index: topic.as_smol_str().clone(),
                    category,
                },
            ));
        }
        if index.price_decimals > MAX_INDEX_PRICE_DECIMALS {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::InvalidMetadata {
                    code: topic.as_smol_str().clone(),
                },
            ));
        }
        if let Some(ref mic) = index.market_id
            && !is_valid_market_id(mic.as_str())
        {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::InvalidMetadata {
                    code: topic.as_smol_str().clone(),
                },
            ));
        }
        if let Some(ref ccy) = index.currency
            && !is_valid_currency(ccy.as_str())
        {
            return Err(MarketIndicesDataError::Invalid(
                MarketIndicesInvalidReason::InvalidMetadata {
                    code: topic.as_smol_str().clone(),
                },
            ));
        }

        indices.push(MarketIndexDescriptor {
            index: SelectedMarketIndex {
                topic,
                name: parse_name(index.name)?,
            },
            category,
            asset_class: index.asset_class,
            price_decimals: index.price_decimals,
            market_id: index.market_id,
            currency: index.currency,
            featured: index.featured,
        });
    }

    Ok(MarketIndicesCatalog::new(
        manifest.revision,
        categories.into(),
        indices.into(),
    ))
}

fn is_valid_market_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_INDEX_MARKET_ID_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn is_valid_currency(raw: &str) -> bool {
    (2..=MAX_INDEX_CURRENCY_LEN).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_uppercase())
}

pub fn normalize_selection(
    selection: &[SelectedMarketIndex],
) -> Result<Vec<SelectedMarketIndex>, MarketIndicesDataError> {
    if selection.len() > MAX_SELECTED_INDICES {
        return Err(MarketIndicesDataError::SelectionCapacity {
            limit: MAX_SELECTED_INDICES,
        });
    }
    for index in selection {
        index.name.validate()?;
    }

    let mut seen = AHashSet::with_capacity(selection.len());
    let mut normalized = Vec::with_capacity(selection.len());
    for index in selection {
        if seen.insert(index.topic.clone()) {
            normalized.push(index.clone());
        }
    }
    Ok(normalized)
}

pub fn reconcile_selection(
    selection: &[SelectedMarketIndex],
    catalog: &MarketIndicesCatalog,
) -> (Vec<SelectedMarketIndex>, bool) {
    let mut reconciled = Vec::with_capacity(selection.len());
    let mut changed = false;
    for selected in selection {
        if let Some(desc) = catalog.descriptor_of(&selected.topic) {
            if desc.index.name != selected.name {
                changed = true;
            }
            reconciled.push(desc.index.clone());
        } else {
            changed = true;
        }
    }
    (reconciled, changed)
}

pub const fn extract_session_limit(state: &SessionEntitlements) -> u32 {
    state.features.market_indices
}

pub const ACTION_ADD_FEATURED: u16 = 1;
pub const ACTION_OPEN_SELECTOR: u16 = 2;

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    NoticeSpec::new(LocalizedText::literal(
        lang.text("widget.market_indices.logged_out"),
    ))
    .with_icon(Some(IconName::Lock))
}

pub fn empty_selection_notice(lang: &LanguageState, has_catalog_entries: bool) -> NoticeSpec {
    let base = NoticeSpec::new(LocalizedText::literal(
        lang.text("widget.market_indices.select_at_least_one"),
    ))
    .with_icon(Some(IconName::Activity));
    if has_catalog_entries {
        base.with_primary_action(
            ACTION_ADD_FEATURED,
            LocalizedText::key("widget.market_indices.add_featured_cta"),
        )
        .with_secondary_action(
            ACTION_OPEN_SELECTOR,
            LocalizedText::key("widget.market_indices.choose"),
        )
    } else {
        base.with_primary_action(
            ACTION_OPEN_SELECTOR,
            LocalizedText::key("widget.market_indices.choose"),
        )
    }
}

fn validate_code(code: &str) -> Result<SmolStr, MarketIndicesDataError> {
    if code.is_empty() || code.trim() != code || code.chars().count() > MAX_CODE_CHARS {
        return Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::InvalidCode,
        ));
    }
    Ok(SmolStr::new(code))
}

fn validate_name(value: &str) -> Result<(), MarketIndicesDataError> {
    if value.is_empty() || value.trim() != value || value.chars().count() > MAX_NAME_CHARS {
        return Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::NameFormat,
        ));
    }
    Ok(())
}

fn parse_name(name: LocalizedLabel) -> Result<LocalizedMarketIndexName, MarketIndicesDataError> {
    LocalizedMarketIndexName::new(name.en, name.zh)
}
