use std::time::Duration;

use market_model::venue::VenueId;
use serde::{Deserialize, Serialize};
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::us_universe::UsUniverseKind;

const fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketHeatmapTab {
    #[default]
    Spot,
    Perps,
    UsStocks,
}

impl MarketHeatmapTab {
    pub const ALL: [Self; 3] = [Self::Spot, Self::Perps, Self::UsStocks];

    pub const fn index(self) -> usize {
        match self {
            Self::Spot => 0,
            Self::Perps => 1,
            Self::UsStocks => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Perps,
            2 => Self::UsStocks,
            _ => Self::Spot,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Spot => "spot",
            Self::Perps => "perps",
            Self::UsStocks => "us_stocks",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Spot => "widget.market_heatmap.tab_spot",
            Self::Perps => "widget.market_heatmap.tab_perps",
            Self::UsStocks => "widget.market_heatmap.tab_us_stocks",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AreaScaleMode {
    #[default]
    Linear,
    Balanced,
    Equal,
}

impl AreaScaleMode {
    pub const ALL: [Self; 3] = [Self::Linear, Self::Balanced, Self::Equal];

    pub const fn index(self) -> usize {
        match self {
            Self::Linear => 0,
            Self::Balanced => 1,
            Self::Equal => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Balanced,
            2 => Self::Equal,
            _ => Self::Linear,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Balanced => "balanced",
            Self::Equal => "equal",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Linear => "widget.market_heatmap.scale_linear",
            Self::Balanced => "widget.market_heatmap.scale_balanced",
            Self::Equal => "widget.market_heatmap.scale_equal",
        }
    }

    pub fn transform_weight(self, raw: f64) -> f64 {
        if !(raw.is_finite() && raw > 0.0) {
            return 0.0;
        }
        match self {
            Self::Linear => raw,
            Self::Balanced => raw.sqrt(),
            Self::Equal => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TileLimit {
    Top30,
    #[default]
    Top50,
    Top100,
}

impl TileLimit {
    pub const ALL: [Self; 3] = [Self::Top30, Self::Top50, Self::Top100];

    pub const fn count(self) -> usize {
        match self {
            Self::Top30 => 30,
            Self::Top50 => 50,
            Self::Top100 => 100,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Top30 => 0,
            Self::Top50 => 1,
            Self::Top100 => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Top30,
            2 => Self::Top100,
            _ => Self::Top50,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Top30 => "top_30",
            Self::Top50 => "top_50",
            Self::Top100 => "top_100",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Top30 => "widget.market_heatmap.limit_30",
            Self::Top50 => "widget.market_heatmap.limit_50",
            Self::Top100 => "widget.market_heatmap.limit_100",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshCadence {
    #[default]
    OneMin,
    FiveMin,
    TenMin,
}

impl RefreshCadence {
    pub const ALL: [Self; 3] = [Self::OneMin, Self::FiveMin, Self::TenMin];

    pub const fn duration(self) -> Duration {
        match self {
            Self::OneMin => Duration::from_secs(60),
            Self::FiveMin => Duration::from_secs(300),
            Self::TenMin => Duration::from_secs(600),
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::OneMin => 0,
            Self::FiveMin => 1,
            Self::TenMin => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::FiveMin,
            2 => Self::TenMin,
            _ => Self::OneMin,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::OneMin => "1m",
            Self::FiveMin => "5m",
            Self::TenMin => "10m",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::OneMin => "widget.market_heatmap.cadence_1m",
            Self::FiveMin => "widget.market_heatmap.cadence_5m",
            Self::TenMin => "widget.market_heatmap.cadence_10m",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerpSizeMetric {
    #[default]
    Volume24h,
    OpenInterest,
}

impl PerpSizeMetric {
    pub const ALL: [Self; 2] = [Self::Volume24h, Self::OpenInterest];

    pub const fn index(self) -> usize {
        match self {
            Self::Volume24h => 0,
            Self::OpenInterest => 1,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::OpenInterest,
            _ => Self::Volume24h,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Volume24h => "volume_24h",
            Self::OpenInterest => "open_interest",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Volume24h => "widget.market_heatmap.metric_volume_24h",
            Self::OpenInterest => "widget.market_heatmap.metric_open_interest",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerpColorMetric {
    #[default]
    Change24h,
    FundingApr,
}

impl PerpColorMetric {
    pub const ALL: [Self; 2] = [Self::Change24h, Self::FundingApr];

    pub const fn index(self) -> usize {
        match self {
            Self::Change24h => 0,
            Self::FundingApr => 1,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::FundingApr,
            _ => Self::Change24h,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Change24h => "change_24h",
            Self::FundingApr => "funding_apr",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Change24h => "widget.market_heatmap.metric_change_24h",
            Self::FundingApr => "widget.market_heatmap.metric_funding_apr",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquitySizeMetric {
    #[default]
    Turnover,
    MarketCap,
}

impl EquitySizeMetric {
    pub const ALL: [Self; 2] = [Self::Turnover, Self::MarketCap];

    pub const fn index(self) -> usize {
        match self {
            Self::Turnover => 0,
            Self::MarketCap => 1,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::MarketCap,
            _ => Self::Turnover,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Turnover => "turnover",
            Self::MarketCap => "market_cap",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Turnover => "widget.market_heatmap.metric_turnover",
            Self::MarketCap => "widget.market_heatmap.metric_market_cap",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquityColorMetric {
    #[default]
    Change1d,
    ExtendedHours,
    RelativeVolume,
}

impl EquityColorMetric {
    pub const ALL: [Self; 3] = [Self::Change1d, Self::ExtendedHours, Self::RelativeVolume];

    pub const fn index(self) -> usize {
        match self {
            Self::Change1d => 0,
            Self::ExtendedHours => 1,
            Self::RelativeVolume => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::ExtendedHours,
            2 => Self::RelativeVolume,
            _ => Self::Change1d,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Change1d => "change_1d",
            Self::ExtendedHours => "extended_hours",
            Self::RelativeVolume => "relative_volume",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Change1d => "widget.market_heatmap.metric_change_1d",
            Self::ExtendedHours => "widget.market_heatmap.metric_extended_hours",
            Self::RelativeVolume => "widget.market_heatmap.metric_rvol",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquityLayoutMode {
    #[default]
    Sector,
    Flat,
}

impl EquityLayoutMode {
    pub const ALL: [Self; 2] = [Self::Sector, Self::Flat];

    pub const fn index(self) -> usize {
        match self {
            Self::Sector => 0,
            Self::Flat => 1,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Flat,
            _ => Self::Sector,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Sector => "sector",
            Self::Flat => "flat",
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Sector => "widget.market_heatmap.layout_sector",
            Self::Flat => "widget.market_heatmap.layout_flat",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SpotTabConfig {
    #[serde(default)]
    pub venues: Vec<VenueId>,
    #[serde(default = "default_true")]
    pub exclude_stablecoins: bool,
    #[serde(default)]
    pub exclude_majors: bool,
}

impl Default for SpotTabConfig {
    fn default() -> Self {
        Self {
            venues: Vec::new(),
            exclude_stablecoins: true,
            exclude_majors: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PerpsTabConfig {
    #[serde(default)]
    pub venues: Vec<VenueId>,
    #[serde(default)]
    pub size_metric: PerpSizeMetric,
    #[serde(default)]
    pub color_metric: PerpColorMetric,
    #[serde(default = "default_true")]
    pub exclude_stablecoins: bool,
    #[serde(default)]
    pub exclude_majors: bool,
}

impl Default for PerpsTabConfig {
    fn default() -> Self {
        Self {
            venues: Vec::new(),
            size_metric: PerpSizeMetric::default(),
            color_metric: PerpColorMetric::default(),
            exclude_stablecoins: true,
            exclude_majors: false,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct UsStocksTabConfig {
    #[serde(default)]
    pub universe: UsUniverseKind,
    #[serde(default)]
    pub size_metric: EquitySizeMetric,
    #[serde(default)]
    pub color_metric: EquityColorMetric,
    #[serde(default)]
    pub layout_mode: EquityLayoutMode,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketHeatmapConfig {
    #[serde(default)]
    pub active_tab: MarketHeatmapTab,
    #[serde(default)]
    pub area_scale: AreaScaleMode,
    #[serde(default)]
    pub tile_limit: TileLimit,
    #[serde(default)]
    pub refresh_cadence: RefreshCadence,
    #[serde(default)]
    pub spot: SpotTabConfig,
    #[serde(default)]
    pub perps: PerpsTabConfig,
    #[serde(default)]
    pub us_stocks: UsStocksTabConfig,
}

impl MarketHeatmapConfig {
    pub fn normalize(&mut self) {
        self.spot.venues.sort_unstable();
        self.spot.venues.dedup();
        self.perps.venues.sort_unstable();
        self.perps.venues.dedup();
    }
}

impl WidgetConfig for MarketHeatmapConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
