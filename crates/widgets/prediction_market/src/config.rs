use market_model::{
    prediction::{PredictionEventRef, PredictionEventsSort, PredictionRange},
    venue::{VenueId, VenueMask},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::math::clamp_f32;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const MAX_PINNED_MARKETS: usize = 6;
pub const DEFAULT_SUBPANEL_SPLIT_RATIO: f32 = 0.65;
pub const MIN_SUBPANEL_SPLIT_RATIO: f32 = 0.30;
pub const MAX_SUBPANEL_SPLIT_RATIO: f32 = 0.85;
pub const DEFAULT_WHALE_THRESHOLD_USD: f64 = 10_000.0;
pub const BOOK_GROUPING_MULTIPLIERS: [u32; 5] = [1, 2, 5, 10, 25];
pub const PREDICTION_VENUES: [VenueId; 3] =
    [VenueId::Polymarket, VenueId::Kalshi, VenueId::Hyperliquid];

pub const fn prediction_venues_mask() -> VenueMask {
    VenueMask::from_slice(&PREDICTION_VENUES)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum WidgetMode {
    #[default]
    #[serde(rename = "scanner")]
    Scanner = 0,
    #[serde(rename = "monitor")]
    Monitor = 1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ChartScale {
    #[default]
    #[serde(rename = "auto")]
    Auto = 0,
    #[serde(rename = "zero_to_hundred")]
    ZeroToHundred = 1,
    #[serde(rename = "logit")]
    Logit = 2,
}

impl ChartScale {
    pub const ALL: [Self; 3] = [Self::Auto, Self::ZeroToHundred, Self::Logit];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum OddsUnit {
    #[default]
    #[serde(rename = "percent")]
    Percent = 0,
    #[serde(rename = "cents")]
    Cents = 1,
    #[serde(rename = "decimal")]
    Decimal = 2,
    #[serde(rename = "american")]
    American = 3,
}

impl OddsUnit {
    pub const ALL: [Self; 4] = [Self::Percent, Self::Cents, Self::Decimal, Self::American];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CurveStyle {
    #[default]
    #[serde(rename = "linear")]
    Linear = 0,
    #[serde(rename = "step")]
    Step = 1,
}

impl CurveStyle {
    pub const ALL: [Self; 2] = [Self::Linear, Self::Step];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ChartMode {
    #[default]
    #[serde(rename = "trend")]
    Trend = 0,
    #[serde(rename = "distribution")]
    Distribution = 1,
}

impl ChartMode {
    pub const ALL: [Self; 2] = [Self::Trend, Self::Distribution];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum PrimarySubpanelTab {
    #[default]
    #[serde(rename = "outcomes")]
    Outcomes = 0,
    #[serde(rename = "rules")]
    Rules = 1,
}

impl PrimarySubpanelTab {
    pub const ALL: [Self; 2] = [Self::Outcomes, Self::Rules];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Rules,
            _ => Self::Outcomes,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum DetailTab {
    #[default]
    #[serde(rename = "yes_no_chart")]
    YesNoChart = 0,
    #[serde(rename = "book")]
    Book = 1,
    #[serde(rename = "depth")]
    Depth = 2,
    #[serde(rename = "trades")]
    Trades = 3,
}

impl DetailTab {
    pub const ALL: [Self; 4] = [Self::YesNoChart, Self::Book, Self::Depth, Self::Trades];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Book,
            2 => Self::Depth,
            3 => Self::Trades,
            _ => Self::YesNoChart,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NarrowTab {
    #[default]
    Trend = 0,
    Outcomes = 1,
    Rules = 2,
}

impl NarrowTab {
    pub const ALL: [Self; 3] = [Self::Trend, Self::Outcomes, Self::Rules];

    pub const fn from_primary(tab: PrimarySubpanelTab) -> Self {
        match tab {
            PrimarySubpanelTab::Outcomes => Self::Outcomes,
            PrimarySubpanelTab::Rules => Self::Rules,
        }
    }

    pub const fn to_primary(self) -> Option<PrimarySubpanelTab> {
        match self {
            Self::Trend => None,
            Self::Outcomes => Some(PrimarySubpanelTab::Outcomes),
            Self::Rules => Some(PrimarySubpanelTab::Rules),
        }
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Outcomes,
            2 => Self::Rules,
            _ => Self::Trend,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum SubPanelDock {
    #[default]
    #[serde(rename = "right")]
    Right = 0,
    #[serde(rename = "bottom")]
    Bottom = 1,
}

impl SubPanelDock {
    pub const ALL: [Self; 2] = [Self::Right, Self::Bottom];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum BookMode {
    #[default]
    #[serde(rename = "both")]
    Both = 0,
    #[serde(rename = "bids_only")]
    BidsOnly = 1,
    #[serde(rename = "asks_only")]
    AsksOnly = 2,
}

impl BookMode {
    pub const ALL: [Self; 3] = [Self::Both, Self::BidsOnly, Self::AsksOnly];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum OutcomeSortField {
    #[default]
    #[serde(rename = "probability")]
    Probability = 0,
    #[serde(rename = "change_24h")]
    Change24h = 1,
    #[serde(rename = "volume_24h")]
    Volume24h = 2,
    #[serde(rename = "volume_total")]
    VolumeTotal = 3,
    #[serde(rename = "liquidity")]
    Liquidity = 4,
    #[serde(rename = "spread")]
    Spread = 5,
    #[serde(rename = "implied_apy")]
    ImpliedApy = 6,
    #[serde(rename = "label")]
    Label = 7,
}

impl OutcomeSortField {
    pub const ALL: [Self; 8] = [
        Self::Probability,
        Self::Change24h,
        Self::Volume24h,
        Self::VolumeTotal,
        Self::Liquidity,
        Self::Spread,
        Self::ImpliedApy,
        Self::Label,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinToggleResult {
    Pinned,
    Unpinned,
    CapReached,
}

const fn default_prediction_mask_bits() -> u8 {
    prediction_venues_mask().bits()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannerFilterConfig {
    #[serde(default)]
    pub venue_filter: Option<VenueId>,
    #[serde(default = "default_prediction_mask_bits")]
    pub venue_mask_bits: u8,
    #[serde(default)]
    pub category: Option<SmolStr>,
    #[serde(default)]
    pub search: SmolStr,
    #[serde(default)]
    pub sort: PredictionEventsSort,
    #[serde(default)]
    pub ai_translate_enabled: bool,
}

impl Default for ScannerFilterConfig {
    fn default() -> Self {
        Self {
            venue_filter: None,
            venue_mask_bits: default_prediction_mask_bits(),
            category: None,
            search: SmolStr::new_static(""),
            sort: PredictionEventsSort::Volume24h,
            ai_translate_enabled: false,
        }
    }
}

impl ScannerFilterConfig {
    pub fn effective_venue_mask(&self) -> VenueMask {
        let allowed = prediction_venues_mask();
        if let Some(venue) = self.venue_filter
            && allowed.contains(venue)
        {
            return VenueMask::single(venue);
        }
        let masked = VenueMask::from_bits_truncate(self.venue_mask_bits).intersection(allowed);
        if masked.is_empty() { allowed } else { masked }
    }

    pub fn set_venue_mask(&mut self, mask: VenueMask) {
        let cleaned = mask.intersection(prediction_venues_mask());
        self.venue_mask_bits = if cleaned.is_empty() {
            prediction_venues_mask().bits()
        } else {
            cleaned.bits()
        };
    }

    pub fn matches_venue(&self, venue: VenueId) -> bool {
        self.effective_venue_mask().contains(venue)
    }

    pub fn sanitized(mut self) -> Self {
        let allowed = prediction_venues_mask();
        if let Some(v) = self.venue_filter
            && !allowed.contains(v)
        {
            self.venue_filter = None;
        }
        let cleaned = VenueMask::from_bits_truncate(self.venue_mask_bits).intersection(allowed);
        self.venue_mask_bits = if cleaned.is_empty() {
            allowed.bits()
        } else {
            cleaned.bits()
        };
        if let Some(cat) = &self.category
            && cat.trim().is_empty()
        {
            self.category = None;
        }
        self
    }
}

const fn default_true() -> bool {
    true
}

const fn default_split_ratio() -> f32 {
    DEFAULT_SUBPANEL_SPLIT_RATIO
}

const fn default_grouping_mult() -> u32 {
    1
}

const fn default_whale_threshold() -> f64 {
    DEFAULT_WHALE_THRESHOLD_USD
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PredictionMarketTabConfig {
    #[serde(default)]
    pub mode: WidgetMode,
    #[serde(default)]
    pub event: Option<PredictionEventRef>,
    #[serde(default)]
    pub range: PredictionRange,
    #[serde(default)]
    pub chart_scale: ChartScale,
    #[serde(default)]
    pub odds_unit: OddsUnit,
    #[serde(default)]
    pub curve_style: CurveStyle,
    #[serde(default)]
    pub chart_mode: ChartMode,
    #[serde(default)]
    pub show_candles: bool,
    #[serde(default = "default_true")]
    pub show_volume: bool,
    #[serde(default = "default_true")]
    pub show_area: bool,
    #[serde(default = "default_true")]
    pub show_midline_50: bool,
    #[serde(default)]
    pub show_bid_ask_guides: bool,
    #[serde(default)]
    pub show_future_dimming: bool,
    #[serde(default)]
    pub vig_normalized: bool,
    #[serde(default)]
    pub ruler_active: bool,
    #[serde(default = "default_true")]
    pub subpanel_open: bool,
    #[serde(default)]
    pub subpanel_dock: SubPanelDock,
    #[serde(default)]
    pub primary_tab: PrimarySubpanelTab,
    #[serde(default)]
    pub detail_tab: DetailTab,
    #[serde(default = "default_split_ratio")]
    pub split_ratio: f32,
    #[serde(default)]
    pub book_mode: BookMode,
    #[serde(default = "default_grouping_mult")]
    pub book_grouping_mult: u32,
    #[serde(default)]
    pub trade_min_notional: f64,
    #[serde(default = "default_whale_threshold")]
    pub whale_threshold: f64,
    #[serde(default)]
    pub whale_sound_enabled: bool,
    #[serde(default)]
    pub outcomes_sort: OutcomeSortField,
    #[serde(default)]
    pub outcomes_sort_asc: bool,
    #[serde(default)]
    pub active_group: Option<SmolStr>,
    #[serde(default)]
    pub detail_market_id: Option<SmolStr>,
    #[serde(default)]
    pub detail_leg_id: Option<SmolStr>,
    #[serde(default)]
    pub detail_dismissed_by_user: bool,
    #[serde(default)]
    pub pinned_market_ids: Vec<SmolStr>,
    #[serde(default)]
    pub ai_translate_enabled: bool,
    #[serde(default)]
    pub scanner: ScannerFilterConfig,
}

impl Default for PredictionMarketTabConfig {
    fn default() -> Self {
        Self {
            mode: WidgetMode::Scanner,
            event: None,
            range: PredictionRange::All,
            chart_scale: ChartScale::Auto,
            odds_unit: OddsUnit::Percent,
            curve_style: CurveStyle::Linear,
            chart_mode: ChartMode::Trend,
            show_candles: false,
            show_volume: true,
            show_area: true,
            show_midline_50: true,
            show_bid_ask_guides: false,
            show_future_dimming: false,
            vig_normalized: false,
            ruler_active: false,
            subpanel_open: true,
            subpanel_dock: SubPanelDock::Right,
            primary_tab: PrimarySubpanelTab::Outcomes,
            detail_tab: DetailTab::YesNoChart,
            split_ratio: DEFAULT_SUBPANEL_SPLIT_RATIO,
            book_mode: BookMode::Both,
            book_grouping_mult: 1,
            trade_min_notional: 0.0,
            whale_threshold: DEFAULT_WHALE_THRESHOLD_USD,
            whale_sound_enabled: false,
            outcomes_sort: OutcomeSortField::Probability,
            outcomes_sort_asc: false,
            active_group: None,
            detail_market_id: None,
            detail_leg_id: None,
            detail_dismissed_by_user: false,
            pinned_market_ids: Vec::new(),
            ai_translate_enabled: false,
            scanner: ScannerFilterConfig::default(),
        }
    }
}

impl PredictionMarketTabConfig {
    pub fn clamp_split_ratio(ratio: f32) -> f32 {
        if !ratio.is_finite() {
            return DEFAULT_SUBPANEL_SPLIT_RATIO;
        }
        clamp_f32(ratio, MIN_SUBPANEL_SPLIT_RATIO, MAX_SUBPANEL_SPLIT_RATIO)
    }

    pub fn normalize_grouping_mult(mult: u32) -> u32 {
        if BOOK_GROUPING_MULTIPLIERS.contains(&mult) {
            return mult;
        }
        let mut best = BOOK_GROUPING_MULTIPLIERS[0];
        let mut best_dist = mult.abs_diff(best);
        for &cand in &BOOK_GROUPING_MULTIPLIERS[1..] {
            let dist = mult.abs_diff(cand);
            if dist < best_dist {
                best = cand;
                best_dist = dist;
            }
        }
        best
    }

    pub fn sanitized(mut self) -> Self {
        self.split_ratio = Self::clamp_split_ratio(self.split_ratio);
        self.book_grouping_mult = Self::normalize_grouping_mult(self.book_grouping_mult);
        self.trade_min_notional =
            if self.trade_min_notional.is_finite() && self.trade_min_notional > 0.0 {
                self.trade_min_notional
            } else {
                0.0
            };
        self.whale_threshold = if self.whale_threshold.is_finite() && self.whale_threshold > 0.0 {
            self.whale_threshold
        } else {
            DEFAULT_WHALE_THRESHOLD_USD
        };
        if let Some(id) = &self.detail_market_id
            && id.trim().is_empty()
        {
            self.detail_market_id = None;
        }
        if let Some(id) = &self.detail_leg_id
            && id.trim().is_empty()
        {
            self.detail_leg_id = None;
        }
        if self.detail_market_id.is_none() {
            self.detail_leg_id = None;
        } else {
            self.detail_dismissed_by_user = false;
        }
        let mut deduped = Vec::with_capacity(self.pinned_market_ids.len().min(MAX_PINNED_MARKETS));
        for id in self.pinned_market_ids {
            if deduped.len() >= MAX_PINNED_MARKETS {
                break;
            }
            if !id.is_empty() && !deduped.contains(&id) {
                deduped.push(id);
            }
        }
        self.pinned_market_ids = deduped;
        self.scanner = self.scanner.sanitized();
        self
    }

    pub fn pin_market(&mut self, market_id: SmolStr) -> bool {
        if market_id.is_empty() {
            return false;
        }
        if self.pinned_market_ids.contains(&market_id) {
            return true;
        }
        if self.pinned_market_ids.len() >= MAX_PINNED_MARKETS {
            return false;
        }
        self.pinned_market_ids.push(market_id);
        true
    }

    pub fn unpin_market(&mut self, market_id: &str) -> bool {
        if let Some(pos) = self
            .pinned_market_ids
            .iter()
            .position(|id| id.as_str() == market_id)
        {
            self.pinned_market_ids.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn toggle_pin_market(&mut self, market_id: SmolStr) -> PinToggleResult {
        if self.unpin_market(market_id.as_str()) {
            return PinToggleResult::Unpinned;
        }
        if self.pin_market(market_id) {
            PinToggleResult::Pinned
        } else {
            PinToggleResult::CapReached
        }
    }

    pub const fn is_book_stream_active(&self) -> bool {
        (self.subpanel_open
            && matches!(self.primary_tab, PrimarySubpanelTab::Outcomes)
            && self.detail_market_id.is_some()
            && matches!(self.detail_tab, DetailTab::Book | DetailTab::Depth))
            || self.show_bid_ask_guides
    }

    pub const fn is_trades_stream_active(&self) -> bool {
        (self.subpanel_open
            && matches!(self.primary_tab, PrimarySubpanelTab::Outcomes)
            && self.detail_market_id.is_some()
            && matches!(self.detail_tab, DetailTab::Trades))
            || self.whale_sound_enabled
    }

    pub fn referenced_venues(&self) -> VenueMask {
        let mut mask = self.scanner.effective_venue_mask();
        if let Some(ev) = &self.event {
            mask.insert(ev.route.venue);
        }
        mask
    }
}

impl WidgetConfig for PredictionMarketTabConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}
