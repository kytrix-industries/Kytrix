use market_model::prediction::PredictionRange as MarketPredictionRange;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const MAX_CHART_CURVES: usize = 12;
pub const SUB_PANEL_RATIO_MIN: f32 = 0.2;
pub const SUB_PANEL_RATIO_MAX: f32 = 0.8;
pub const SUB_PANEL_RATIO_DEFAULT: f32 = 0.36;
pub const DEFAULT_TRADE_MIN_NOTIONAL: f64 = 0.0;
pub const DEFAULT_WHALE_THRESHOLD: f64 = 1_000.0;
pub const BOOK_GROUPING_OPTIONS: [u16; 3] = [1, 10, 100];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventViewMode {
    #[default]
    Compare,
    SingleMarket,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinaryChartMode {
    #[default]
    YesOnly,
    NoOnly,
    YesAndNo,
}

impl BinaryChartMode {
    pub const ALL: [Self; 3] = [Self::YesOnly, Self::NoOnly, Self::YesAndNo];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::YesOnly => "widget.prediction_market.binary_yes",
            Self::NoOnly => "widget.prediction_market.binary_no",
            Self::YesAndNo => "widget.prediction_market.binary_both",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbabilityScaleMode {
    #[default]
    Auto,
    Full01,
    Logit,
}

impl ProbabilityScaleMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Full01, Self::Logit];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Auto => "widget.prediction_market.scale_auto",
            Self::Full01 => "widget.prediction_market.scale_full",
            Self::Logit => "widget.prediction_market.scale_logit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OddsDisplayUnit {
    #[default]
    Percent,
    Cents,
    DecimalOdds,
    AmericanOdds,
}

impl OddsDisplayUnit {
    pub const ALL: [Self; 4] = [
        Self::Percent,
        Self::Cents,
        Self::DecimalOdds,
        Self::AmericanOdds,
    ];

    pub const fn short_label_key(self) -> &'static str {
        match self {
            Self::Percent => "widget.prediction_market.unit_percent",
            Self::Cents => "widget.prediction_market.unit_cents",
            Self::DecimalOdds => "widget.prediction_market.unit_decimal",
            Self::AmericanOdds => "widget.prediction_market.unit_american",
        }
    }

    pub const fn full_label_key(self) -> &'static str {
        match self {
            Self::Percent => "widget.prediction_market.unit_percent_name",
            Self::Cents => "widget.prediction_market.unit_cents_name",
            Self::DecimalOdds => "widget.prediction_market.unit_decimal_name",
            Self::AmericanOdds => "widget.prediction_market.unit_american_name",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurveStyle {
    #[default]
    Step,
    Linear,
}

impl CurveStyle {
    pub const ALL: [Self; 2] = [Self::Step, Self::Linear];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Step => "widget.prediction_market.curve_step",
            Self::Linear => "widget.prediction_market.curve_linear",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubPanelDock {
    #[default]
    Bottom,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubPanelTab {
    #[default]
    Book,
    Depth,
    Trades,
    Outcomes,
}

impl SubPanelTab {
    pub const ALL: [Self; 4] = [Self::Book, Self::Depth, Self::Trades, Self::Outcomes];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Book => "widget.prediction_market.tab_book",
            Self::Depth => "widget.prediction_market.tab_depth",
            Self::Trades => "widget.prediction_market.tab_trades",
            Self::Outcomes => "widget.prediction_market.tab_outcomes",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookDisplayMode {
    #[default]
    All,
    Bids,
    Asks,
}

impl BookDisplayMode {
    pub const ALL: [Self; 3] = [Self::All, Self::Bids, Self::Asks];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.prediction_market.book_all",
            Self::Bids => "widget.prediction_market.book_bids",
            Self::Asks => "widget.prediction_market.book_asks",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepthYAxisUnit {
    #[default]
    Shares,
    NotionalUsdc,
}

impl DepthYAxisUnit {
    pub const ALL: [Self; 2] = [Self::Shares, Self::NotionalUsdc];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Shares => "widget.prediction_market.depth_shares",
            Self::NotionalUsdc => "widget.prediction_market.depth_usdc",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeSortField {
    #[default]
    Probability,
    Change24h,
    Volume24h,
    VolumeTotal,
    Liquidity,
    Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OutcomeSortSpec {
    #[serde(default)]
    pub field: OutcomeSortField,
    #[serde(default = "default_true")]
    pub descending: bool,
}

impl Default for OutcomeSortSpec {
    fn default() -> Self {
        Self {
            field: OutcomeSortField::Probability,
            descending: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredictionRange {
    Hour1,
    Hour6,
    #[default]
    Day1,
    Week1,
    Month1,
    All,
}

impl PredictionRange {
    pub const ALL: [Self; 6] = [
        Self::Hour1,
        Self::Hour6,
        Self::Day1,
        Self::Week1,
        Self::Month1,
        Self::All,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Hour1 => "widget.prediction_market.range.hour_1",
            Self::Hour6 => "widget.prediction_market.range.hour_6",
            Self::Day1 => "widget.prediction_market.range.day_1",
            Self::Week1 => "widget.prediction_market.range.week_1",
            Self::Month1 => "widget.prediction_market.range.month_1",
            Self::All => "widget.prediction_market.range.all",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Hour1 => "1H",
            Self::Hour6 => "6H",
            Self::Day1 => "1D",
            Self::Week1 => "1W",
            Self::Month1 => "1M",
            Self::All => "ALL",
        }
    }

    pub const fn to_market_range(self) -> MarketPredictionRange {
        match self {
            Self::Hour1 => MarketPredictionRange::Hour1,
            Self::Hour6 => MarketPredictionRange::Hour6,
            Self::Day1 => MarketPredictionRange::Day1,
            Self::Week1 => MarketPredictionRange::Week1,
            Self::Month1 => MarketPredictionRange::Month1,
            Self::All => MarketPredictionRange::All,
        }
    }

    pub const fn duration_ms(self) -> Option<i64> {
        match self {
            Self::Hour1 => Some(3_600_000),
            Self::Hour6 => Some(21_600_000),
            Self::Day1 => Some(86_400_000),
            Self::Week1 => Some(604_800_000),
            Self::Month1 => Some(2_592_000_000),
            Self::All => None,
        }
    }
}

const fn default_true() -> bool {
    true
}

const fn default_sub_panel_ratio() -> f32 {
    SUB_PANEL_RATIO_DEFAULT
}

const fn default_book_grouping() -> u16 {
    10
}

const fn default_whale_threshold() -> f64 {
    DEFAULT_WHALE_THRESHOLD
}

pub fn snap_book_grouping(raw: u16) -> u16 {
    match raw {
        0..=5 => 1,
        6..=50 => 10,
        _ => 100,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PredictionMarketTabConfig {
    #[serde(default)]
    pub range: PredictionRange,
    #[serde(default)]
    pub event_view: EventViewMode,
    #[serde(default)]
    pub binary_mode: BinaryChartMode,
    #[serde(default)]
    pub focused_market_id: Option<SmolStr>,
    #[serde(default)]
    pub focused_leg_id: Option<SmolStr>,
    #[serde(default)]
    pub pinned_market_ids: Vec<SmolStr>,
    #[serde(default)]
    pub scale_mode: ProbabilityScaleMode,
    #[serde(default)]
    pub odds_unit: OddsDisplayUnit,
    #[serde(default)]
    pub curve_style: CurveStyle,
    #[serde(default = "default_true")]
    pub show_area_fill: bool,
    #[serde(default = "default_true")]
    pub show_spread_guides: bool,
    #[serde(default = "default_true")]
    pub show_midline_50: bool,
    #[serde(default = "default_true")]
    pub sub_panel_open: bool,
    #[serde(default)]
    pub sub_panel_dock: SubPanelDock,
    #[serde(default)]
    pub sub_panel_tab: SubPanelTab,
    #[serde(default = "default_sub_panel_ratio")]
    pub sub_panel_ratio: f32,
    #[serde(default)]
    pub book_mode: BookDisplayMode,
    #[serde(default = "default_book_grouping")]
    pub book_grouping: u16,
    #[serde(default)]
    pub depth_y_unit: DepthYAxisUnit,
    #[serde(default)]
    pub trade_min_notional: f64,
    #[serde(default = "default_whale_threshold")]
    pub whale_threshold: f64,
    #[serde(default)]
    pub whale_sound_enabled: bool,
    #[serde(default)]
    pub outcomes_sort: OutcomeSortSpec,
    #[serde(default)]
    pub active_group: Option<SmolStr>,
    #[serde(default)]
    pub ai_translated: bool,
}

impl Default for PredictionMarketTabConfig {
    fn default() -> Self {
        Self {
            range: PredictionRange::Day1,
            event_view: EventViewMode::Compare,
            binary_mode: BinaryChartMode::YesOnly,
            focused_market_id: None,
            focused_leg_id: None,
            pinned_market_ids: Vec::new(),
            scale_mode: ProbabilityScaleMode::Auto,
            odds_unit: OddsDisplayUnit::Percent,
            curve_style: CurveStyle::Step,
            show_area_fill: true,
            show_spread_guides: true,
            show_midline_50: true,
            sub_panel_open: true,
            sub_panel_dock: SubPanelDock::Bottom,
            sub_panel_tab: SubPanelTab::Book,
            sub_panel_ratio: SUB_PANEL_RATIO_DEFAULT,
            book_mode: BookDisplayMode::All,
            book_grouping: 10,
            depth_y_unit: DepthYAxisUnit::Shares,
            trade_min_notional: DEFAULT_TRADE_MIN_NOTIONAL,
            whale_threshold: DEFAULT_WHALE_THRESHOLD,
            whale_sound_enabled: false,
            outcomes_sort: OutcomeSortSpec::default(),
            active_group: None,
            ai_translated: false,
        }
    }
}

impl WidgetConfig for PredictionMarketTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

impl PredictionMarketTabConfig {
    pub fn normalize(&mut self) {
        if !self.sub_panel_ratio.is_finite() {
            self.sub_panel_ratio = SUB_PANEL_RATIO_DEFAULT;
        } else {
            self.sub_panel_ratio = self
                .sub_panel_ratio
                .clamp(SUB_PANEL_RATIO_MIN, SUB_PANEL_RATIO_MAX);
        }

        if !self.trade_min_notional.is_finite() || self.trade_min_notional < 0.0 {
            self.trade_min_notional = 0.0;
        }

        if !self.whale_threshold.is_finite() || self.whale_threshold < 1.0 {
            self.whale_threshold = DEFAULT_WHALE_THRESHOLD;
        }

        self.book_grouping = snap_book_grouping(self.book_grouping);

        let mut deduped = Vec::with_capacity(self.pinned_market_ids.len().min(MAX_CHART_CURVES));
        for id in self.pinned_market_ids.drain(..) {
            if id.is_empty() || deduped.iter().any(|existing| existing == &id) {
                continue;
            }
            deduped.push(id);
            if deduped.len() == MAX_CHART_CURVES {
                break;
            }
        }
        self.pinned_market_ids = deduped;

        if self
            .focused_market_id
            .as_ref()
            .is_some_and(SmolStr::is_empty)
        {
            self.focused_market_id = None;
        }
        if self.focused_leg_id.as_ref().is_some_and(SmolStr::is_empty) {
            self.focused_leg_id = None;
        }
        if self.active_group.as_ref().is_some_and(SmolStr::is_empty) {
            self.active_group = None;
        }
    }

    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }
}
