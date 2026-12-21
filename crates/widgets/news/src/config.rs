use ahash::AHashSet;
use kytrix_model::domains::{NewsItem, NewsKind, NewsSource};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const WIDGET_CONFIG_SCHEMA_VERSION: WidgetConfigSchemaVersion =
    WidgetConfigSchemaVersion::new(2);
pub const NEWS_WIDGET_ID: &str = "kytrix.news";
pub const MAX_WATCH_KEYWORDS: usize = 64;
pub const MAX_EXCLUDED_KEYWORDS: usize = 64;
pub const MAX_BLOCKED_CHANNELS: usize = 128;
pub const MAX_SELECTED_CHANNELS: usize = 128;
pub const MAX_KEYWORD_LEN: usize = 64;
pub const MIN_SPLITTER_RATIO: f32 = 0.40;
pub const MAX_SPLITTER_RATIO: f32 = 0.78;
pub const DEFAULT_SPLITTER_RATIO: f32 = 0.62;
pub const WARM_MAX_ITEMS: usize = 200;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CategoryMask(pub u8);

impl Default for CategoryMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl CategoryMask {
    pub const EMPTY: Self = Self(0);
    pub const GENERAL: Self = Self(1 << 0);
    pub const CRYPTO: Self = Self(1 << 1);
    pub const POLITICAL: Self = Self(1 << 2);
    pub const ALL: Self = Self(0b111);

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn bit_for(kind: NewsKind) -> u8 {
        match kind {
            NewsKind::General => Self::GENERAL.0,
            NewsKind::Crypto => Self::CRYPTO.0,
            NewsKind::Political => Self::POLITICAL.0,
        }
    }

    pub const fn contains(self, kind: NewsKind) -> bool {
        (self.0 & Self::bit_for(kind)) != 0
    }

    pub const fn with(self, kind: NewsKind) -> Self {
        Self((self.0 | Self::bit_for(kind)) & Self::ALL.0)
    }

    pub const fn without(self, kind: NewsKind) -> Self {
        Self((self.0 & !Self::bit_for(kind)) & Self::ALL.0)
    }

    pub const fn toggle(self, kind: NewsKind) -> Self {
        Self((self.0 ^ Self::bit_for(kind)) & Self::ALL.0)
    }

    pub const fn is_all(self) -> bool {
        (self.0 & Self::ALL.0) == Self::ALL.0
    }

    pub const fn is_empty(self) -> bool {
        (self.0 & Self::ALL.0) == 0
    }

    pub fn normalize(&mut self) {
        self.0 &= Self::ALL.0;
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceMask(pub u8);

impl Default for SourceMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl SourceMask {
    pub const EMPTY: Self = Self(0);
    pub const TELEGRAM: Self = Self(1 << 0);
    pub const FINANCIAL_JUICE: Self = Self(1 << 1);
    pub const ALL: Self = Self(0b11);

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn bit_for(source: NewsSource) -> u8 {
        match source {
            NewsSource::Telegram => Self::TELEGRAM.0,
            NewsSource::FinancialJuice => Self::FINANCIAL_JUICE.0,
        }
    }

    pub const fn contains(self, source: NewsSource) -> bool {
        (self.0 & Self::bit_for(source)) != 0
    }

    pub const fn with(self, source: NewsSource) -> Self {
        Self((self.0 | Self::bit_for(source)) & Self::ALL.0)
    }

    pub const fn without(self, source: NewsSource) -> Self {
        Self((self.0 & !Self::bit_for(source)) & Self::ALL.0)
    }

    pub const fn toggle(self, source: NewsSource) -> Self {
        Self((self.0 ^ Self::bit_for(source)) & Self::ALL.0)
    }

    pub const fn is_all(self) -> bool {
        (self.0 & Self::ALL.0) == Self::ALL.0
    }

    pub const fn is_empty(self) -> bool {
        (self.0 & Self::ALL.0) == 0
    }

    pub fn normalize(&mut self) {
        self.0 &= Self::ALL.0;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsViewMode {
    #[default]
    Feed,
    Headlines,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsAlertScope {
    #[default]
    AllMatched,
    PriorityOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewsAlertConfig {
    pub sound_enabled: bool,
    pub toast_enabled: bool,
    pub scope: NewsAlertScope,
    pub breaking_enabled: bool,
}

impl Default for NewsAlertConfig {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            toast_enabled: true,
            scope: NewsAlertScope::AllMatched,
            breaking_enabled: true,
        }
    }
}

pub fn clamp_splitter_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(MIN_SPLITTER_RATIO, MAX_SPLITTER_RATIO)
    } else {
        DEFAULT_SPLITTER_RATIO
    }
}

fn sanitize_token(raw: &str, max_chars: usize) -> Option<SmolStr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_lowercase();
    let end = lowered
        .char_indices()
        .nth(max_chars)
        .map_or(lowered.len(), |(idx, _)| idx);
    let bounded = lowered[..end].trim();
    if bounded.is_empty() {
        None
    } else {
        Some(SmolStr::new(bounded))
    }
}

fn sanitize_string_list(list: &mut Vec<SmolStr>, max_chars: usize, max_items: usize) {
    let mut seen = AHashSet::with_capacity(list.len());
    list.retain_mut(|item| {
        let Some(clean) = sanitize_token(item.as_str(), max_chars) else {
            return false;
        };
        if clean.as_str() != item.as_str() {
            *item = clean;
        }
        seen.insert(item.clone())
    });
    if list.len() > max_items {
        let excess = list.len() - max_items;
        list.drain(..excess);
    }
}

fn add_token_to_list(
    list: &mut Vec<SmolStr>,
    raw: &str,
    max_chars: usize,
    max_items: usize,
) -> bool {
    let Some(clean) = sanitize_token(raw, max_chars) else {
        return false;
    };
    if list.iter().any(|existing| existing == &clean) {
        return false;
    }
    if list.len() >= max_items {
        list.remove(0);
    }
    list.push(clean);
    true
}

fn remove_token_from_list(list: &mut Vec<SmolStr>, raw: &str, max_chars: usize) -> bool {
    let Some(clean) = sanitize_token(raw, max_chars) else {
        return false;
    };
    if let Some(pos) = list.iter().position(|existing| existing == &clean) {
        list.remove(pos);
        true
    } else {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewsConfig {
    pub categories: CategoryMask,
    pub sources: SourceMask,
    pub selected_channels: Vec<SmolStr>,
    pub blocked_channels: Vec<SmolStr>,
    pub watch_keywords: Vec<SmolStr>,
    pub excluded_keywords: Vec<SmolStr>,
    pub only_bookmarked: bool,
    pub only_priority: bool,
    pub dedup_enabled: bool,
    pub view_mode: NewsViewMode,
    pub auto_translate: bool,
    pub alerts: NewsAlertConfig,
    pub splitter_ratio: f32,
}

impl Default for NewsConfig {
    fn default() -> Self {
        Self {
            categories: CategoryMask::ALL,
            sources: SourceMask::ALL,
            selected_channels: Vec::new(),
            blocked_channels: Vec::new(),
            watch_keywords: Vec::new(),
            excluded_keywords: Vec::new(),
            only_bookmarked: false,
            only_priority: false,
            dedup_enabled: true,
            view_mode: NewsViewMode::Feed,
            auto_translate: false,
            alerts: NewsAlertConfig::default(),
            splitter_ratio: DEFAULT_SPLITTER_RATIO,
        }
    }
}

impl NewsConfig {
    pub fn normalize(&mut self) {
        self.categories.normalize();
        self.sources.normalize();
        self.splitter_ratio = clamp_splitter_ratio(self.splitter_ratio);
        sanitize_string_list(
            &mut self.selected_channels,
            MAX_KEYWORD_LEN,
            MAX_SELECTED_CHANNELS,
        );
        sanitize_string_list(
            &mut self.blocked_channels,
            MAX_KEYWORD_LEN,
            MAX_BLOCKED_CHANNELS,
        );
        sanitize_string_list(
            &mut self.watch_keywords,
            MAX_KEYWORD_LEN,
            MAX_WATCH_KEYWORDS,
        );
        sanitize_string_list(
            &mut self.excluded_keywords,
            MAX_KEYWORD_LEN,
            MAX_EXCLUDED_KEYWORDS,
        );
    }

    pub fn add_watch_keyword(&mut self, keyword: &str) -> bool {
        add_token_to_list(
            &mut self.watch_keywords,
            keyword,
            MAX_KEYWORD_LEN,
            MAX_WATCH_KEYWORDS,
        )
    }

    pub fn remove_watch_keyword(&mut self, keyword: &str) -> bool {
        remove_token_from_list(&mut self.watch_keywords, keyword, MAX_KEYWORD_LEN)
    }

    pub fn add_excluded_keyword(&mut self, keyword: &str) -> bool {
        add_token_to_list(
            &mut self.excluded_keywords,
            keyword,
            MAX_KEYWORD_LEN,
            MAX_EXCLUDED_KEYWORDS,
        )
    }

    pub fn remove_excluded_keyword(&mut self, keyword: &str) -> bool {
        remove_token_from_list(&mut self.excluded_keywords, keyword, MAX_KEYWORD_LEN)
    }

    pub fn block_channel(&mut self, channel: &str) -> bool {
        add_token_to_list(
            &mut self.blocked_channels,
            channel,
            MAX_KEYWORD_LEN,
            MAX_BLOCKED_CHANNELS,
        )
    }

    pub fn unblock_channel(&mut self, channel: &str) -> bool {
        remove_token_from_list(&mut self.blocked_channels, channel, MAX_KEYWORD_LEN)
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(!self.categories.is_all())
            + usize::from(!self.sources.is_all())
            + usize::from(!self.selected_channels.is_empty())
            + usize::from(self.only_bookmarked)
            + usize::from(self.only_priority)
            + usize::from(!self.dedup_enabled)
            + usize::from(!self.blocked_channels.is_empty())
            + usize::from(!self.excluded_keywords.is_empty())
    }

    pub fn reset_filters(&mut self) {
        self.categories = CategoryMask::ALL;
        self.sources = SourceMask::ALL;
        self.selected_channels.clear();
        self.only_bookmarked = false;
        self.only_priority = false;
        self.dedup_enabled = true;
        self.blocked_channels.clear();
        self.excluded_keywords.clear();
    }
}

impl WidgetConfig for NewsConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WIDGET_CONFIG_SCHEMA_VERSION;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewsWarm {
    pub account_id: SmolStr,
    pub items: Vec<NewsItem>,
    pub bookmarked_ids: Vec<SmolStr>,
    pub selected_wire_id: Option<SmolStr>,
    pub scroll_y: f32,
    pub paused: bool,
    pub search_query: SmolStr,
}

impl NewsWarm {
    pub fn normalize(&mut self) {
        if self.items.len() > WARM_MAX_ITEMS {
            self.items.truncate(WARM_MAX_ITEMS);
        }
        if !self.scroll_y.is_finite() || self.scroll_y < 0.0 {
            self.scroll_y = 0.0;
        }
        let mut seen = AHashSet::with_capacity(self.bookmarked_ids.len());
        self.bookmarked_ids.retain(|id| {
            let trimmed = id.trim();
            !trimmed.is_empty() && seen.insert(id.clone())
        });
    }
}
