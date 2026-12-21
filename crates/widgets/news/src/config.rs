use kytrix_model::domains::{NewsItem, NewsKind};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const WIDGET_CONFIG_SCHEMA_VERSION: WidgetConfigSchemaVersion =
    WidgetConfigSchemaVersion::new(3);
pub const NEWS_WIDGET_ID: &str = "kytrix.news";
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

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsViewMode {
    #[default]
    Feed,
    Headlines,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewsAlertConfig {
    pub sound_enabled: bool,
    pub toast_enabled: bool,
}

impl Default for NewsAlertConfig {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            toast_enabled: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewsConfig {
    pub view_mode: NewsViewMode,
    pub categories: CategoryMask,
    pub auto_translate: bool,
    pub alerts: NewsAlertConfig,
}

impl Default for NewsConfig {
    fn default() -> Self {
        Self {
            view_mode: NewsViewMode::Feed,
            categories: CategoryMask::ALL,
            auto_translate: false,
            alerts: NewsAlertConfig::default(),
        }
    }
}

impl NewsConfig {
    pub fn normalize(&mut self) {
        self.categories.normalize();
    }
}

impl WidgetConfig for NewsConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WIDGET_CONFIG_SCHEMA_VERSION;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewsWarm {
    pub account_id: SmolStr,
    pub items: Vec<NewsItem>,
    pub selected_wire_id: Option<SmolStr>,
    pub scroll_y: f32,
    pub search_query: SmolStr,
}

impl NewsWarm {
    pub fn normalize(&mut self) {
        if self.items.len() > WARM_MAX_ITEMS {
            self.items.truncate(WARM_MAX_ITEMS);
        }
        if !(self.scroll_y.is_finite() && self.scroll_y >= 0.0) {
            self.scroll_y = 0.0;
        }
    }
}
