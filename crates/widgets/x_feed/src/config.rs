use i18n::locale::Locale;
use kytrix_model::domains::{XPost, XSelection, XUserProfile};
use market_model::venue::{BINANCE_SPOT, HYPERLIQUID_CORE_SPOT, OKX_SPOT, VenueId, VenueRoute};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::controls::icon::IconName;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::{text::fold_lowercase, translation::TranslatedPost};

pub const MAX_WARM_POSTS: usize = 200;
pub const MAX_KEYWORDS: usize = 64;
pub const MAX_KEYWORD_CHARS: usize = 64;
pub const MAX_USER_PREFS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoSpotVenue {
    Binance,
    Okx,
    Hyperliquid,
}

impl CryptoSpotVenue {
    pub const ALL: [Self; 3] = [Self::Binance, Self::Okx, Self::Hyperliquid];

    pub const fn venue_id(self) -> VenueId {
        match self {
            Self::Binance => VenueId::Binance,
            Self::Okx => VenueId::Okx,
            Self::Hyperliquid => VenueId::Hyperliquid,
        }
    }

    pub const fn from_venue_id(venue: VenueId) -> Option<Self> {
        match venue {
            VenueId::Binance => Some(Self::Binance),
            VenueId::Okx => Some(Self::Okx),
            VenueId::Hyperliquid => Some(Self::Hyperliquid),
            VenueId::Longbridge | VenueId::Polymarket | VenueId::Kalshi => None,
        }
    }

    pub const fn display_name_key(self) -> &'static str {
        self.venue_id().display_name_key()
    }

    pub const fn brand_icon(self) -> IconName {
        match self {
            Self::Binance => IconName::BrandBinance,
            Self::Okx => IconName::BrandOkx,
            Self::Hyperliquid => IconName::BrandHyperliquid,
        }
    }

    pub const fn spot_scope(self) -> &'static str {
        match self {
            Self::Binance => BINANCE_SPOT,
            Self::Okx => OKX_SPOT,
            Self::Hyperliquid => HYPERLIQUID_CORE_SPOT,
        }
    }

    pub const fn spot_route(self) -> VenueRoute {
        VenueRoute::new_static(self.venue_id(), self.spot_scope())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetClassPreference {
    #[default]
    CryptoFirst,
    EquitiesFirst,
}

pub fn normalize_crypto_spot_priority(input: &[CryptoSpotVenue]) -> [CryptoSpotVenue; 3] {
    let mut out = [CryptoSpotVenue::Binance; 3];
    let mut len = 0usize;
    for &venue in input {
        if !out[..len].contains(&venue) {
            out[len] = venue;
            len += 1;
            if len == 3 {
                return out;
            }
        }
    }
    for venue in CryptoSpotVenue::ALL {
        if !out[..len].contains(&venue) {
            out[len] = venue;
            len += 1;
            if len == 3 {
                break;
            }
        }
    }
    out
}

pub fn normalize_keyword(raw: &str) -> Option<SmolStr> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed.chars().count() > MAX_KEYWORD_CHARS {
        return None;
    }
    let folded = fold_lowercase(collapsed.as_str());
    (!folded.is_empty()).then(|| SmolStr::new(folded))
}

pub fn normalize_keywords(list: &mut Vec<SmolStr>) {
    let mut cleaned = Vec::with_capacity(list.len().min(MAX_KEYWORDS));
    for raw in list.drain(..) {
        if let Some(norm) = normalize_keyword(raw.as_str())
            && !cleaned.contains(&norm)
        {
            cleaned.push(norm);
            if cleaned.len() >= MAX_KEYWORDS {
                break;
            }
        }
    }
    *list = cleaned;
}

fn normalize_user_ids(list: &mut Vec<u64>) {
    let mut cleaned = Vec::with_capacity(list.len().min(MAX_USER_PREFS));
    for id in list.drain(..) {
        if id != 0 && !cleaned.contains(&id) {
            cleaned.push(id);
            if cleaned.len() >= MAX_USER_PREFS {
                break;
            }
        }
    }
    *list = cleaned;
}

const fn default_true() -> bool {
    true
}

const fn default_crypto_spot_priority() -> [CryptoSpotVenue; 3] {
    CryptoSpotVenue::ALL
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct XFeedMarketConfig {
    #[serde(default = "default_true")]
    pub show_sparklines: bool,
    #[serde(default = "default_crypto_spot_priority")]
    pub crypto_spot_priority: [CryptoSpotVenue; 3],
    #[serde(default)]
    pub asset_class_preference: AssetClassPreference,
}

impl Default for XFeedMarketConfig {
    fn default() -> Self {
        Self {
            show_sparklines: true,
            crypto_spot_priority: default_crypto_spot_priority(),
            asset_class_preference: AssetClassPreference::CryptoFirst,
        }
    }
}

impl XFeedMarketConfig {
    pub fn normalize(&mut self) {
        self.crypto_spot_priority = normalize_crypto_spot_priority(&self.crypto_spot_priority);
    }

    pub fn crypto_spot_priority_deduped(&self) -> [CryptoSpotVenue; 3] {
        normalize_crypto_spot_priority(&self.crypto_spot_priority)
    }

    pub fn rank_of(&self, venue: CryptoSpotVenue) -> usize {
        let deduped = self.crypto_spot_priority_deduped();
        deduped.iter().position(|&v| v == venue).unwrap_or(3)
    }

    pub fn move_crypto_venue_up(&mut self, venue: CryptoSpotVenue) -> bool {
        self.normalize();
        let Some(idx) = self.crypto_spot_priority.iter().position(|&v| v == venue) else {
            return false;
        };
        if idx == 0 {
            return false;
        }
        self.crypto_spot_priority.swap(idx - 1, idx);
        true
    }

    pub fn move_crypto_venue_down(&mut self, venue: CryptoSpotVenue) -> bool {
        self.normalize();
        let Some(idx) = self.crypto_spot_priority.iter().position(|&v| v == venue) else {
            return false;
        };
        if idx + 1 >= self.crypto_spot_priority.len() {
            return false;
        }
        self.crypto_spot_priority.swap(idx, idx + 1);
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct XFeedFilterConfig {
    #[serde(default = "default_true")]
    pub show_reposts: bool,
    #[serde(default = "default_true")]
    pub show_quotes: bool,
    #[serde(default)]
    pub media_only: bool,
    #[serde(default)]
    pub starred_only: bool,
    #[serde(default = "default_true")]
    pub show_thumbnails: bool,
    #[serde(default)]
    pub highlight_keywords: Vec<SmolStr>,
    #[serde(default)]
    pub mute_keywords: Vec<SmolStr>,
}

impl Default for XFeedFilterConfig {
    fn default() -> Self {
        Self {
            show_reposts: true,
            show_quotes: true,
            media_only: false,
            starred_only: false,
            show_thumbnails: true,
            highlight_keywords: Vec::new(),
            mute_keywords: Vec::new(),
        }
    }
}

impl XFeedFilterConfig {
    pub fn normalize(&mut self) {
        normalize_keywords(&mut self.highlight_keywords);
        normalize_keywords(&mut self.mute_keywords);
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(!self.show_reposts)
            + usize::from(!self.show_quotes)
            + usize::from(self.media_only)
            + usize::from(self.starred_only)
            + usize::from(!self.show_thumbnails)
            + self.mute_keywords.len()
    }

    pub fn is_default_filters(&self) -> bool {
        self.show_reposts
            && self.show_quotes
            && !self.media_only
            && !self.starred_only
            && self.show_thumbnails
            && self.mute_keywords.is_empty()
    }

    pub fn reset_filters(&mut self) {
        self.show_reposts = true;
        self.show_quotes = true;
        self.media_only = false;
        self.starred_only = false;
        self.show_thumbnails = true;
        self.mute_keywords.clear();
    }

    pub fn add_highlight_keyword(&mut self, raw: &str) -> bool {
        let Some(norm) = normalize_keyword(raw) else {
            return false;
        };
        if self.highlight_keywords.len() >= MAX_KEYWORDS || self.highlight_keywords.contains(&norm)
        {
            return false;
        }
        self.highlight_keywords.push(norm);
        true
    }

    pub fn remove_highlight_keyword(&mut self, keyword: &str) -> bool {
        let before = self.highlight_keywords.len();
        self.highlight_keywords.retain(|k| k.as_str() != keyword);
        self.highlight_keywords.len() != before
    }

    pub fn add_mute_keyword(&mut self, raw: &str) -> bool {
        let Some(norm) = normalize_keyword(raw) else {
            return false;
        };
        if self.mute_keywords.len() >= MAX_KEYWORDS || self.mute_keywords.contains(&norm) {
            return false;
        }
        self.mute_keywords.push(norm);
        true
    }

    pub fn remove_mute_keyword(&mut self, keyword: &str) -> bool {
        let before = self.mute_keywords.len();
        self.mute_keywords.retain(|k| k.as_str() != keyword);
        self.mute_keywords.len() != before
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct XFeedAlertConfig {
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_true")]
    pub normal_sound: bool,
    #[serde(default = "default_true")]
    pub starred_sound: bool,
    #[serde(default = "default_true")]
    pub keyword_sound: bool,
    #[serde(default = "default_true")]
    pub toast_enabled: bool,
}

impl Default for XFeedAlertConfig {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            normal_sound: true,
            starred_sound: true,
            keyword_sound: true,
            toast_enabled: true,
        }
    }
}

impl XFeedAlertConfig {
    pub const fn has_any_sound_enabled(&self) -> bool {
        self.sound_enabled && (self.normal_sound || self.starred_sound || self.keyword_sound)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct XFeedConfig {
    #[serde(default)]
    pub filter: XFeedFilterConfig,
    #[serde(default)]
    pub market: XFeedMarketConfig,
    #[serde(default)]
    pub alerts: XFeedAlertConfig,
    #[serde(default)]
    pub auto_translate: bool,
    #[serde(default)]
    pub starred_user_ids: Vec<u64>,
    #[serde(default)]
    pub muted_user_ids: Vec<u64>,
}

impl XFeedConfig {
    pub fn normalize(&mut self) {
        self.filter.normalize();
        self.market.normalize();
        normalize_user_ids(&mut self.starred_user_ids);
        normalize_user_ids(&mut self.muted_user_ids);
    }

    pub fn is_starred_user(&self, x_user_id: u64) -> bool {
        self.starred_user_ids.contains(&x_user_id)
    }

    pub fn toggle_starred_user(&mut self, x_user_id: u64) -> bool {
        if x_user_id == 0 {
            return false;
        }
        if let Some(pos) = self.starred_user_ids.iter().position(|&id| id == x_user_id) {
            self.starred_user_ids.remove(pos);
            false
        } else {
            if self.starred_user_ids.len() >= MAX_USER_PREFS {
                self.starred_user_ids.remove(0);
            }
            self.starred_user_ids.push(x_user_id);
            true
        }
    }

    pub fn is_muted_user(&self, x_user_id: u64) -> bool {
        self.muted_user_ids.contains(&x_user_id)
    }

    pub fn toggle_muted_user(&mut self, x_user_id: u64) -> bool {
        if x_user_id == 0 {
            return false;
        }
        if let Some(pos) = self.muted_user_ids.iter().position(|&id| id == x_user_id) {
            self.muted_user_ids.remove(pos);
            false
        } else {
            if self.muted_user_ids.len() >= MAX_USER_PREFS {
                self.muted_user_ids.remove(0);
            }
            self.muted_user_ids.push(x_user_id);
            true
        }
    }

    pub fn remove_user_prefs(&mut self, x_user_id: u64) {
        self.starred_user_ids.retain(|&id| id != x_user_id);
        self.muted_user_ids.retain(|&id| id != x_user_id);
    }
}

impl WidgetConfig for XFeedConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::new(3);
}

#[derive(Clone, Debug, Default)]
pub struct XFeedWarm {
    pub account_id: Option<SmolStr>,
    pub selections: Vec<XSelection>,
    pub profiles: Vec<XUserProfile>,
    pub posts: Vec<XPost>,
    pub scroll_y: f32,
    pub selected_post_id: Option<u64>,
    pub author_focus: Option<u64>,
    pub search_query: SmolStr,
    pub inspector_open: bool,
    pub translations: Vec<(u64, Locale, TranslatedPost)>,
    pub show_original_ids: Vec<u64>,
}
