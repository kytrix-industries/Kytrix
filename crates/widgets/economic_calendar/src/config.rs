use ahash::AHashSet;
use data_core::time::UnixMillis;
use kytrix_model::domains::{CalendarCategory, CalendarDate, CalendarImportance};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const WIDGET_CONFIG_SCHEMA_VERSION: WidgetConfigSchemaVersion =
    WidgetConfigSchemaVersion::new(2);
pub const MAX_PINNED_SERIES: usize = 256;
pub const MAX_PINNED_EVENTS: usize = 512;
pub const PINNED_EVENT_EXPIRY_GRACE_MS: i64 = 30 * 86_400_000;
pub const MIN_SPLITTER_RATIO: f32 = 0.42;
pub const MAX_SPLITTER_RATIO: f32 = 0.78;
pub const DEFAULT_SPLITTER_RATIO: f32 = 0.62;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateRangePreset {
    Yesterday,
    Today,
    Tomorrow,
    #[default]
    ThisWeek,
    NextWeek,
    NextMonth,
}

impl DateRangePreset {
    pub const ALL: [Self; 6] = [
        Self::Yesterday,
        Self::Today,
        Self::Tomorrow,
        Self::ThisWeek,
        Self::NextWeek,
        Self::NextMonth,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Yesterday => "widget.economic_calendar.yesterday",
            Self::Today => "widget.economic_calendar.today",
            Self::Tomorrow => "widget.economic_calendar.tomorrow",
            Self::ThisWeek => "widget.economic_calendar.this_week",
            Self::NextWeek => "widget.economic_calendar.next_week",
            Self::NextMonth => "widget.economic_calendar.next_month",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ImportanceMask(u8);

impl Default for ImportanceMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl ImportanceMask {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(0x0F);
    pub const DISPLAY_ORDER: [CalendarImportance; 4] = [
        CalendarImportance::High,
        CalendarImportance::Medium,
        CalendarImportance::Low,
        CalendarImportance::Unspecified,
    ];

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 0x0F)
    }

    pub fn from_display_indices(indices: &[usize]) -> Self {
        if indices.is_empty() {
            return Self::ALL;
        }
        let mut mask = Self::EMPTY;
        for &idx in indices {
            if let Some(&imp) = Self::DISPLAY_ORDER.get(idx) {
                mask = mask.with(imp);
            }
        }
        if mask.is_empty() || mask.is_all() {
            Self::ALL
        } else {
            mask
        }
    }

    pub fn to_display_indices(self) -> Vec<usize> {
        if self.is_all() || self.is_empty() {
            return Vec::new();
        }
        Self::DISPLAY_ORDER
            .iter()
            .enumerate()
            .filter_map(|(idx, &imp)| self.contains(imp).then_some(idx))
            .collect()
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn bit_for(importance: CalendarImportance) -> u8 {
        match importance {
            CalendarImportance::Unspecified => 1 << 0,
            CalendarImportance::Low => 1 << 1,
            CalendarImportance::Medium => 1 << 2,
            CalendarImportance::High => 1 << 3,
        }
    }

    pub const fn contains(self, importance: CalendarImportance) -> bool {
        (self.0 & Self::bit_for(importance)) != 0
    }

    pub const fn with(self, importance: CalendarImportance) -> Self {
        Self(self.0 | Self::bit_for(importance))
    }

    pub const fn without(self, importance: CalendarImportance) -> Self {
        Self(self.0 & !Self::bit_for(importance))
    }

    pub const fn toggle(self, importance: CalendarImportance) -> Self {
        Self(self.0 ^ Self::bit_for(importance))
    }

    pub const fn is_all(self) -> bool {
        (self.0 & 0x0F) == 0x0F
    }

    pub const fn is_empty(self) -> bool {
        (self.0 & 0x0F) == 0
    }

    pub fn normalize(&mut self) {
        self.0 &= 0x0F;
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CategoryMask(u16);

impl Default for CategoryMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl CategoryMask {
    const ALL_BITS: u16 = (1u16 << 14) - 1;
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(Self::ALL_BITS);

    pub const fn from_bits(bits: u16) -> Self {
        Self(bits & Self::ALL_BITS)
    }

    pub fn from_indices(indices: &[usize]) -> Self {
        if indices.is_empty() {
            return Self::ALL;
        }
        let mut mask = Self::EMPTY;
        for &idx in indices {
            if let Some(&cat) = CalendarCategory::ALL.get(idx) {
                mask = mask.with(cat);
            }
        }
        if mask.is_empty() || mask.is_all() {
            Self::ALL
        } else {
            mask
        }
    }

    pub fn to_indices(self) -> Vec<usize> {
        if self.is_all() || self.is_empty() {
            return Vec::new();
        }
        CalendarCategory::ALL
            .iter()
            .enumerate()
            .filter_map(|(idx, &cat)| self.contains(cat).then_some(idx))
            .collect()
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn index_for(category: CalendarCategory) -> u8 {
        match category {
            CalendarCategory::Unspecified => 0,
            CalendarCategory::CentralBank => 1,
            CalendarCategory::Inflation => 2,
            CalendarCategory::Employment => 3,
            CalendarCategory::Growth => 4,
            CalendarCategory::Manufacturing => 5,
            CalendarCategory::Consumer => 6,
            CalendarCategory::Trade => 7,
            CalendarCategory::Housing => 8,
            CalendarCategory::Bonds => 9,
            CalendarCategory::Confidence => 10,
            CalendarCategory::Speech => 11,
            CalendarCategory::Holiday => 12,
            CalendarCategory::Other => 13,
        }
    }

    pub const fn bit_for(category: CalendarCategory) -> u16 {
        1u16 << Self::index_for(category)
    }

    pub const fn contains(self, category: CalendarCategory) -> bool {
        (self.0 & Self::bit_for(category)) != 0
    }

    pub const fn with(self, category: CalendarCategory) -> Self {
        Self(self.0 | Self::bit_for(category))
    }

    pub const fn without(self, category: CalendarCategory) -> Self {
        Self(self.0 & !Self::bit_for(category))
    }

    pub const fn toggle(self, category: CalendarCategory) -> Self {
        Self(self.0 ^ Self::bit_for(category))
    }

    pub const fn is_all(self) -> bool {
        (self.0 & Self::ALL_BITS) == Self::ALL_BITS
    }

    pub const fn is_empty(self) -> bool {
        (self.0 & Self::ALL_BITS) == 0
    }

    pub fn normalize(&mut self) {
        self.0 &= Self::ALL_BITS;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertScope {
    #[default]
    HighAndPinned,
    PinnedOnly,
    AllMatched,
}

impl AlertScope {
    pub const ALL: [Self; 3] = [Self::HighAndPinned, Self::PinnedOnly, Self::AllMatched];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::HighAndPinned => "widget.economic_calendar.scope_high_and_pinned",
            Self::PinnedOnly => "widget.economic_calendar.scope_pinned_only",
            Self::AllMatched => "widget.economic_calendar.scope_all_matched",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreReleaseLeadTime {
    Off,
    Min1,
    #[default]
    Min5,
    Min15,
}

impl PreReleaseLeadTime {
    pub const ALL: [Self; 4] = [Self::Off, Self::Min1, Self::Min5, Self::Min15];

    pub const fn minutes(self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Min1 => Some(1),
            Self::Min5 => Some(5),
            Self::Min15 => Some(15),
        }
    }

    pub const fn millis(self) -> Option<i64> {
        match self.minutes() {
            Some(m) => Some(m as i64 * 60_000),
            None => None,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Off => "widget.economic_calendar.lead_off",
            Self::Min1 => "widget.economic_calendar.lead_1m",
            Self::Min5 => "widget.economic_calendar.lead_5m",
            Self::Min15 => "widget.economic_calendar.lead_15m",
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
    #[serde(default)]
    pub lead_time: PreReleaseLeadTime,
    #[serde(default = "default_true")]
    pub on_release: bool,
}

const fn default_true() -> bool {
    true
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            toast_enabled: true,
            scope: AlertScope::HighAndPinned,
            lead_time: PreReleaseLeadTime::Min5,
            on_release: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PinnedEventEntry {
    pub event_id: SmolStr,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EconomicCalendarConfig {
    #[serde(default)]
    pub date_preset: DateRangePreset,
    #[serde(default)]
    pub importances: ImportanceMask,
    #[serde(default)]
    pub categories: CategoryMask,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<SmolStr>,
    #[serde(default)]
    pub upcoming_only: bool,
    #[serde(default)]
    pub pinned_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_series: Vec<SmolStr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_events: Vec<PinnedEventEntry>,
    #[serde(default)]
    pub alerts: AlertConfig,
}

impl EconomicCalendarConfig {
    pub fn normalize(&mut self) {
        self.normalize_at(UnixMillis::now().as_i64());
    }

    pub fn normalize_at(&mut self, now_ms: i64) {
        self.importances.normalize();
        self.categories.normalize();

        self.countries.retain_mut(|code| {
            let trimmed = code.trim();
            if trimmed.is_empty() {
                return false;
            }
            let upper = trimmed.to_ascii_uppercase();
            if upper.as_str() != code.as_str() {
                *code = SmolStr::new(upper);
            }
            true
        });
        self.countries.sort_unstable();
        self.countries.dedup();

        let mut seen_series = AHashSet::with_capacity(self.pinned_series.len());
        self.pinned_series.retain_mut(|series| {
            let trimmed = series.trim();
            if trimmed.is_empty() {
                return false;
            }
            if trimmed.len() != series.len() {
                *series = SmolStr::new(trimmed);
            }
            seen_series.insert(series.clone())
        });
        if self.pinned_series.len() > MAX_PINNED_SERIES {
            let excess = self.pinned_series.len() - MAX_PINNED_SERIES;
            self.pinned_series.drain(..excess);
        }

        let cutoff = now_ms.saturating_sub(PINNED_EVENT_EXPIRY_GRACE_MS);
        let mut seen_events = AHashSet::with_capacity(self.pinned_events.len());
        self.pinned_events.retain_mut(|entry| {
            let trimmed = entry.event_id.trim();
            if trimmed.is_empty() || entry.expires_at_ms < cutoff {
                return false;
            }
            if trimmed.len() != entry.event_id.len() {
                entry.event_id = SmolStr::new(trimmed);
            }
            seen_events.insert(entry.event_id.clone())
        });
        if self.pinned_events.len() > MAX_PINNED_EVENTS {
            let excess = self.pinned_events.len() - MAX_PINNED_EVENTS;
            self.pinned_events.drain(..excess);
        }
    }

    pub fn is_pinned(&self, event_id: &str, series_id: Option<&str>) -> bool {
        if let Some(sid) = series_id
            && self.pinned_series.iter().any(|s| s.as_str() == sid)
        {
            return true;
        }
        self.pinned_events
            .iter()
            .any(|entry| entry.event_id.as_str() == event_id)
    }

    pub fn toggle_pin(
        &mut self,
        event_id: &str,
        series_id: Option<&str>,
        expires_at_ms: i64,
        now_ms: i64,
    ) -> bool {
        if let Some(sid) = series_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(pos) = self.pinned_series.iter().position(|s| s.as_str() == sid) {
                self.pinned_series.remove(pos);
                return false;
            }
            if self.pinned_series.len() >= MAX_PINNED_SERIES {
                self.pinned_series.remove(0);
            }
            self.pinned_series.push(SmolStr::new(sid));
            return true;
        }
        let trimmed_id = event_id.trim();
        if trimmed_id.is_empty() {
            return false;
        }
        if let Some(pos) = self
            .pinned_events
            .iter()
            .position(|entry| entry.event_id.as_str() == trimmed_id)
        {
            self.pinned_events.remove(pos);
            return false;
        }
        self.pinned_events.push(PinnedEventEntry {
            event_id: SmolStr::new(trimmed_id),
            expires_at_ms,
        });
        self.normalize_at(now_ms);
        true
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(!self.importances.is_all())
            + usize::from(!self.categories.is_all())
            + usize::from(!self.countries.is_empty())
            + usize::from(self.upcoming_only)
            + usize::from(self.pinned_only)
    }

    pub fn has_active_filters(&self) -> bool {
        self.active_filter_count() > 0
    }

    pub fn reset_filters(&mut self) {
        self.importances = ImportanceMask::ALL;
        self.categories = CategoryMask::ALL;
        self.countries.clear();
        self.upcoming_only = false;
        self.pinned_only = false;
    }
}

impl WidgetConfig for EconomicCalendarConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WIDGET_CONFIG_SCHEMA_VERSION;
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HistoryPeriod {
    #[default]
    OneYear,
    ThreeYears,
    All,
}

impl HistoryPeriod {
    pub const ALL: [Self; 3] = [Self::OneYear, Self::ThreeYears, Self::All];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::OneYear => "widget.economic_calendar.period_1y",
            Self::ThreeYears => "widget.economic_calendar.period_3y",
            Self::All => "widget.economic_calendar.period_all",
        }
    }

    pub const fn days(self) -> Option<i64> {
        match self {
            Self::OneYear => Some(365),
            Self::ThreeYears => Some(365 * 3 + 1),
            Self::All => None,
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

#[derive(Clone, Debug, PartialEq)]
pub struct CalendarWarm {
    pub account_id: SmolStr,
    pub search_query: SmolStr,
    pub custom_range: Option<(CalendarDate, CalendarDate)>,
    pub selected_event_id: Option<SmolStr>,
    pub scroll_y: f32,
    pub inspector_period: HistoryPeriod,
    pub splitter_ratio: f32,
}

impl Default for CalendarWarm {
    fn default() -> Self {
        Self {
            account_id: SmolStr::default(),
            search_query: SmolStr::default(),
            custom_range: None,
            selected_event_id: None,
            scroll_y: 0.0,
            inspector_period: HistoryPeriod::OneYear,
            splitter_ratio: DEFAULT_SPLITTER_RATIO,
        }
    }
}

impl CalendarWarm {
    pub fn normalize(&mut self) {
        self.splitter_ratio = clamp_splitter_ratio(self.splitter_ratio);
        if !self.scroll_y.is_finite() || self.scroll_y < 0.0 {
            self.scroll_y = 0.0;
        }
        if let Some((from, to)) = self.custom_range
            && (!from.is_valid() || !to.is_valid() || from > to)
        {
            self.custom_range = None;
        }
    }
}
