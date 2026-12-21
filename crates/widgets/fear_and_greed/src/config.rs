use kytrix_model::domains::CnnIndicatorKind;
use market_model::instrument::ListingKey;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::{
    persistence::{WidgetConfig, WidgetConfigSchemaVersion},
    services::LanguageState,
};

const fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SentimentMarket {
    #[default]
    Crypto,
    UsStocks,
}

impl SentimentMarket {
    pub const ALL: [Self; 2] = [Self::Crypto, Self::UsStocks];

    pub const fn index(self) -> usize {
        match self {
            Self::Crypto => 0,
            Self::UsStocks => 1,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Crypto),
            1 => Some(Self::UsStocks),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Crypto => "crypto",
            Self::UsStocks => "us_stocks",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Crypto => "widget.fear_and_greed.market_crypto",
            Self::UsStocks => "widget.fear_and_greed.market_us_stocks",
        }
    }

    pub const fn thresholds(self) -> [u8; 4] {
        match self {
            Self::Crypto => [20, 40, 60, 80],
            Self::UsStocks => [25, 45, 56, 76],
        }
    }

    pub const fn other(self) -> Self {
        match self {
            Self::Crypto => Self::UsStocks,
            Self::UsStocks => Self::Crypto,
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsStocksViewMode {
    #[default]
    Overview,
    Factors,
}

impl UsStocksViewMode {
    pub const ALL: [Self; 2] = [Self::Overview, Self::Factors];

    pub const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Factors => 1,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Overview),
            1 => Some(Self::Factors),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Factors => "factors",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Overview => "widget.fear_and_greed.view_overview",
            Self::Factors => "widget.fear_and_greed.view_factors",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SentimentRangePreset {
    D30,
    D90,
    #[default]
    Y1,
    All,
}

impl SentimentRangePreset {
    pub const ALL: [Self; 4] = [Self::D30, Self::D90, Self::Y1, Self::All];

    pub const fn index(self) -> usize {
        match self {
            Self::D30 => 0,
            Self::D90 => 1,
            Self::Y1 => 2,
            Self::All => 3,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::D30),
            1 => Some(Self::D90),
            2 => Some(Self::Y1),
            3 => Some(Self::All),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::D30 => "d30",
            Self::D90 => "d90",
            Self::Y1 => "y1",
            Self::All => "all",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::D30 => "widget.fear_and_greed.range_30d",
            Self::D90 => "widget.fear_and_greed.range_90d",
            Self::Y1 => "widget.fear_and_greed.range_1y",
            Self::All => "widget.fear_and_greed.range_all",
        }
    }

    pub const fn days(self) -> Option<i64> {
        match self {
            Self::D30 => Some(30),
            Self::D90 => Some(90),
            Self::Y1 => Some(365),
            Self::All => None,
        }
    }

    pub const fn next_wider(self) -> Option<Self> {
        match self {
            Self::D30 => Some(Self::D90),
            Self::D90 => Some(Self::Y1),
            Self::Y1 => Some(Self::All),
            Self::All => None,
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::D30 => "30D",
            Self::D90 => "90D",
            Self::Y1 => "1Y",
            Self::All => "ALL",
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FearAndGreedConfig {
    #[serde(default)]
    pub active_market: SentimentMarket,
    #[serde(default)]
    pub us_view: UsStocksViewMode,
    #[serde(default)]
    pub selected_cnn_indicator: CnnIndicatorKind,
    #[serde(default)]
    pub range_preset: SentimentRangePreset,
    #[serde(default = "default_true")]
    pub show_zone_bands: bool,
    #[serde(default)]
    pub show_ma7: bool,
    #[serde(default = "default_true")]
    pub show_ma30: bool,
    #[serde(default)]
    pub show_cross_market: bool,
    #[serde(default)]
    pub show_price_overlay: bool,
    #[serde(default)]
    pub price_log_scale: bool,
    #[serde(default)]
    pub crypto_overlay_symbol: Option<ListingKey>,
    #[serde(default)]
    pub us_overlay_symbol: Option<ListingKey>,
}

impl Default for FearAndGreedConfig {
    fn default() -> Self {
        Self {
            active_market: SentimentMarket::Crypto,
            us_view: UsStocksViewMode::Overview,
            selected_cnn_indicator: CnnIndicatorKind::MarketMomentumSp500,
            range_preset: SentimentRangePreset::Y1,
            show_zone_bands: true,
            show_ma7: false,
            show_ma30: true,
            show_cross_market: false,
            show_price_overlay: false,
            price_log_scale: false,
            crypto_overlay_symbol: None,
            us_overlay_symbol: None,
        }
    }
}

impl FearAndGreedConfig {
    pub const fn is_factors_view(&self) -> bool {
        matches!(self.active_market, SentimentMarket::UsStocks)
            && matches!(self.us_view, UsStocksViewMode::Factors)
    }

    pub const fn overlay_symbol(&self, market: SentimentMarket) -> Option<&ListingKey> {
        match market {
            SentimentMarket::Crypto => self.crypto_overlay_symbol.as_ref(),
            SentimentMarket::UsStocks => self.us_overlay_symbol.as_ref(),
        }
    }

    pub fn set_overlay_symbol(&mut self, market: SentimentMarket, key: Option<ListingKey>) -> bool {
        let slot = match market {
            SentimentMarket::Crypto => &mut self.crypto_overlay_symbol,
            SentimentMarket::UsStocks => &mut self.us_overlay_symbol,
        };
        if *slot == key {
            return false;
        }
        *slot = key;
        true
    }
}

impl WidgetConfig for FearAndGreedConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::new(2);
}
