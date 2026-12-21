use ahash::AHashSet;
use kytrix_model::domains::XSelection;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const WIDGET_CONFIG_SCHEMA_VERSION: WidgetConfigSchemaVersion =
    WidgetConfigSchemaVersion::new(2);
pub const MAX_SCOPED_ACCOUNTS: usize = 512;
pub const MAX_VIP_ACCOUNTS: usize = 512;
pub const MAX_MUTED_ACCOUNTS: usize = 512;
pub const MAX_KEYWORDS: usize = 32;
pub const MAX_KEYWORD_BYTES: usize = 64;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "mode", content = "ids")]
pub enum AccountScope {
    #[default]
    All,
    Selected(Vec<u64>),
}

impl AccountScope {
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn contains(&self, x_user_id: u64) -> bool {
        match self {
            Self::All => true,
            Self::Selected(ids) => ids.contains(&x_user_id),
        }
    }

    pub fn normalize(&mut self) {
        if let Self::Selected(ids) = self {
            normalize_id_vec(ids, MAX_SCOPED_ACCOUNTS);
            if ids.is_empty() {
                *self = Self::All;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentFilterMask(u8);

impl Default for ContentFilterMask {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl ContentFilterMask {
    pub const EMPTY: Self = Self(0);
    pub const REPOSTS: Self = Self(1 << 0);
    pub const QUOTES: Self = Self(1 << 1);
    pub const MEDIA_ONLY: Self = Self(1 << 2);
    pub const VIP_ONLY: Self = Self(1 << 3);
    pub const DEFAULT: Self = Self((1 << 0) | (1 << 1));
    const ALL_BITS: u8 = 0x0F;

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL_BITS)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn with(self, other: Self) -> Self {
        Self((self.0 | other.0) & Self::ALL_BITS)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0 & Self::ALL_BITS)
    }

    pub const fn toggle(self, other: Self) -> Self {
        Self((self.0 ^ other.0) & Self::ALL_BITS)
    }

    pub const fn set(self, other: Self, enabled: bool) -> Self {
        if enabled {
            self.with(other)
        } else {
            self.without(other)
        }
    }

    pub const fn show_reposts(self) -> bool {
        self.contains(Self::REPOSTS)
    }

    pub const fn show_quotes(self) -> bool {
        self.contains(Self::QUOTES)
    }

    pub const fn media_only(self) -> bool {
        self.contains(Self::MEDIA_ONLY)
    }

    pub const fn vip_only(self) -> bool {
        self.contains(Self::VIP_ONLY)
    }

    pub const fn is_default(self) -> bool {
        (self.0 & Self::ALL_BITS) == Self::DEFAULT.0
    }

    pub fn normalize(&mut self) {
        self.0 &= Self::ALL_BITS;
    }
}

impl std::ops::BitOr for ContentFilterMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self((self.0 | rhs.0) & Self::ALL_BITS)
    }
}

impl std::ops::BitAnd for ContentFilterMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0 & Self::ALL_BITS)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedLayoutMode {
    #[default]
    Card,
    CompactWire,
}

impl FeedLayoutMode {
    pub const ALL: [Self; 2] = [Self::Card, Self::CompactWire];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Card => "widget.x_feed.layout_card",
            Self::CompactWire => "widget.x_feed.layout_wire",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaDisplayMode {
    #[default]
    Show,
    Collapsed,
}

impl MediaDisplayMode {
    pub const ALL: [Self; 2] = [Self::Show, Self::Collapsed];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Show => "widget.x_feed.media_show",
            Self::Collapsed => "widget.x_feed.media_collapsed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeDisplayMode {
    #[default]
    Relative,
    Absolute,
}

impl TimeDisplayMode {
    pub const ALL: [Self; 2] = [Self::Relative, Self::Absolute];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Relative => "widget.x_feed.time_relative",
            Self::Absolute => "widget.x_feed.time_absolute",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertScope {
    Off,
    #[default]
    VipAndKeywordOnly,
    AllMatched,
}

impl AlertScope {
    pub const ALL: [Self; 3] = [Self::Off, Self::VipAndKeywordOnly, Self::AllMatched];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Off => "widget.x_feed.scope_off",
            Self::VipAndKeywordOnly => "widget.x_feed.scope_vip_keyword",
            Self::AllMatched => "widget.x_feed.scope_all",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AlertConfig {
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_true")]
    pub toast_enabled: bool,
    #[serde(default)]
    pub scope: AlertScope,
}

const fn default_true() -> bool {
    true
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            toast_enabled: true,
            scope: AlertScope::VipAndKeywordOnly,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct XFeedConfig {
    #[serde(default)]
    pub account_scope: AccountScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vip_accounts: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub muted_accounts: Vec<u64>,
    #[serde(default)]
    pub content_mask: ContentFilterMask,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlight_keywords: Vec<SmolStr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discard_keywords: Vec<SmolStr>,
    #[serde(default)]
    pub match_highlight_only: bool,
    #[serde(default)]
    pub layout_mode: FeedLayoutMode,
    #[serde(default)]
    pub media_display: MediaDisplayMode,
    #[serde(default)]
    pub time_display: TimeDisplayMode,
    #[serde(default)]
    pub auto_translate: bool,
    #[serde(default)]
    pub alerts: AlertConfig,
}

impl WidgetConfig for XFeedConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WIDGET_CONFIG_SCHEMA_VERSION;
}

impl XFeedConfig {
    pub fn normalize(&mut self) {
        self.account_scope.normalize();
        normalize_id_vec(&mut self.vip_accounts, MAX_VIP_ACCOUNTS);
        normalize_id_vec(&mut self.muted_accounts, MAX_MUTED_ACCOUNTS);
        self.content_mask.normalize();
        normalize_keywords(&mut self.highlight_keywords);
        normalize_keywords(&mut self.discard_keywords);
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(!self.account_scope.is_all())
            + usize::from(!self.muted_accounts.is_empty())
            + usize::from(!self.content_mask.show_reposts())
            + usize::from(!self.content_mask.show_quotes())
            + usize::from(self.content_mask.media_only())
            + usize::from(self.content_mask.vip_only())
            + usize::from(!self.highlight_keywords.is_empty())
            + usize::from(!self.discard_keywords.is_empty())
            + usize::from(self.match_highlight_only)
    }

    pub fn has_active_filters(&self) -> bool {
        self.active_filter_count() > 0
    }

    pub fn reset_filters(&mut self) {
        self.account_scope = AccountScope::All;
        self.muted_accounts.clear();
        self.content_mask = ContentFilterMask::DEFAULT;
        self.highlight_keywords.clear();
        self.discard_keywords.clear();
        self.match_highlight_only = false;
    }

    pub fn is_vip(&self, x_user_id: u64) -> bool {
        self.vip_accounts.contains(&x_user_id)
    }

    pub fn is_muted(&self, x_user_id: u64) -> bool {
        self.muted_accounts.contains(&x_user_id)
    }

    pub fn toggle_vip(&mut self, x_user_id: u64) -> bool {
        toggle_id(&mut self.vip_accounts, x_user_id, MAX_VIP_ACCOUNTS)
    }

    pub fn toggle_muted(&mut self, x_user_id: u64) -> bool {
        toggle_id(&mut self.muted_accounts, x_user_id, MAX_MUTED_ACCOUNTS)
    }

    pub fn set_single_author_scope(&mut self, x_user_id: u64) {
        self.account_scope = AccountScope::Selected(vec![x_user_id]);
    }

    pub fn add_highlight_keyword(&mut self, raw: &str) -> bool {
        add_keyword(&mut self.highlight_keywords, raw)
    }

    pub fn remove_highlight_keyword(&mut self, kw: &str) -> bool {
        remove_keyword(&mut self.highlight_keywords, kw)
    }

    pub fn add_discard_keyword(&mut self, raw: &str) -> bool {
        add_keyword(&mut self.discard_keywords, raw)
    }

    pub fn remove_discard_keyword(&mut self, kw: &str) -> bool {
        remove_keyword(&mut self.discard_keywords, kw)
    }

    pub fn reconcile_selections(&mut self, selections: &[XSelection]) -> bool {
        let valid: AHashSet<u64> = selections.iter().map(|s| s.x_user_id).collect();
        let mut changed = false;

        if let AccountScope::Selected(ids) = &mut self.account_scope {
            let before = ids.len();
            ids.retain(|id| valid.contains(id));
            if ids.len() != before {
                changed = true;
            }
            if ids.is_empty() {
                self.account_scope = AccountScope::All;
                changed = true;
            }
        }

        let before_vip = self.vip_accounts.len();
        self.vip_accounts.retain(|id| valid.contains(id));
        if self.vip_accounts.len() != before_vip {
            changed = true;
        }

        let before_muted = self.muted_accounts.len();
        self.muted_accounts.retain(|id| valid.contains(id));
        if self.muted_accounts.len() != before_muted {
            changed = true;
        }

        changed
    }
}

fn normalize_id_vec(ids: &mut Vec<u64>, max_len: usize) {
    let mut seen = AHashSet::with_capacity(ids.len());
    ids.retain(|id| seen.insert(*id));
    if ids.len() > max_len {
        ids.truncate(max_len);
    }
}

fn toggle_id(ids: &mut Vec<u64>, x_user_id: u64, max_len: usize) -> bool {
    if let Some(pos) = ids.iter().position(|&id| id == x_user_id) {
        ids.remove(pos);
        return false;
    }
    if ids.len() >= max_len {
        ids.remove(0);
    }
    ids.push(x_user_id);
    true
}

fn trim_keyword(raw: &str) -> Option<SmolStr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped = if trimmed.len() <= MAX_KEYWORD_BYTES {
        trimmed
    } else {
        let boundary = trimmed.floor_char_boundary(MAX_KEYWORD_BYTES);
        let slice = trimmed[..boundary].trim_end();
        if slice.is_empty() {
            return None;
        }
        slice
    };
    Some(SmolStr::new(capped))
}

fn normalize_keywords(list: &mut Vec<SmolStr>) {
    let mut seen: AHashSet<String> = AHashSet::with_capacity(list.len());
    list.retain_mut(|item| {
        let Some(clean) = trim_keyword(item.as_str()) else {
            return false;
        };
        let lower = clean.to_lowercase();
        if !seen.insert(lower) {
            return false;
        }
        if clean != *item {
            *item = clean;
        }
        true
    });
    if list.len() > MAX_KEYWORDS {
        list.truncate(MAX_KEYWORDS);
    }
}

fn add_keyword(list: &mut Vec<SmolStr>, raw: &str) -> bool {
    let Some(clean) = trim_keyword(raw) else {
        return false;
    };
    let lower = clean.to_lowercase();
    if list.iter().any(|existing| existing.to_lowercase() == lower) {
        return false;
    }
    if list.len() >= MAX_KEYWORDS {
        return false;
    }
    list.push(clean);
    true
}

fn remove_keyword(list: &mut Vec<SmolStr>, kw: &str) -> bool {
    let lower = kw.trim().to_lowercase();
    let Some(pos) = list
        .iter()
        .position(|existing| existing.to_lowercase() == lower)
    else {
        return false;
    };
    list.remove(pos);
    true
}
