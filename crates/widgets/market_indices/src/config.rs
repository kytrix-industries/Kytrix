use ahash::AHashSet;
use serde::{Deserialize, Deserializer, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::model::{
    MarketIndexTopic, MarketIndicesDataError, SelectedMarketIndex, normalize_selection,
};

pub const MAX_COMPARE_SERIES: usize = 6;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketIndicesView {
    #[default]
    Grid,
    Table,
    Heatmap,
    Compare,
}

impl MarketIndicesView {
    pub const ALL: [Self; 4] = [Self::Grid, Self::Table, Self::Heatmap, Self::Compare];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Grid => "widget.market_indices.grid",
            Self::Table => "widget.market_indices.table",
            Self::Heatmap => "widget.market_indices.heatmap",
            Self::Compare => "widget.market_indices.compare",
        }
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Grid),
            1 => Some(Self::Table),
            2 => Some(Self::Heatmap),
            3 => Some(Self::Compare),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketIndicesSortColumn {
    Name,
    Latest,
    Change,
    ChangePercent,
    Status,
    UpdatedAt,
}

impl MarketIndicesSortColumn {
    pub const ALL: [Self; 6] = [
        Self::Name,
        Self::Latest,
        Self::Change,
        Self::ChangePercent,
        Self::Status,
        Self::UpdatedAt,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Name => "widget.market_indices.sort.name",
            Self::Latest => "widget.market_indices.sort.latest",
            Self::Change => "widget.market_indices.sort.change",
            Self::ChangePercent => "widget.market_indices.sort.change_percent",
            Self::Status => "widget.market_indices.sort.status",
            Self::UpdatedAt => "widget.market_indices.sort.updated_at",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    #[default]
    Desc,
    Asc,
}

impl SortDirection {
    pub const fn toggled(self) -> Self {
        match self {
            Self::Desc => Self::Asc,
            Self::Asc => Self::Desc,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Desc => "widget.market_indices.sort.desc",
            Self::Asc => "widget.market_indices.sort.asc",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct MarketIndicesSort {
    pub column: MarketIndicesSortColumn,
    pub direction: SortDirection,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatmapSizing {
    #[default]
    Equal,
    VolatilityWeighted,
}

impl HeatmapSizing {
    pub const ALL: [Self; 2] = [Self::Equal, Self::VolatilityWeighted];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Equal => "widget.market_indices.heatmap_sizing_equal",
            Self::VolatilityWeighted => "widget.market_indices.heatmap_sizing_move",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareAxis {
    #[default]
    Clock,
    SessionProgress,
}

impl CompareAxis {
    pub const ALL: [Self; 2] = [Self::Clock, Self::SessionProgress];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Clock => "widget.market_indices.compare_axis_clock",
            Self::SessionProgress => "widget.market_indices.compare_axis_progress",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MarketIndicesConfig {
    pub selection: Vec<SelectedMarketIndex>,
    pub pinned: Vec<MarketIndexTopic>,
    pub compare_topics: Vec<MarketIndexTopic>,
    pub view: MarketIndicesView,
    pub group_by_category: bool,
    pub collapsed_categories: Vec<SmolStr>,
    pub sort: Option<MarketIndicesSort>,
    pub heatmap_sizing: HeatmapSizing,
    pub compare_axis: CompareAxis,
}

impl Default for MarketIndicesConfig {
    fn default() -> Self {
        Self {
            selection: Vec::new(),
            pinned: Vec::new(),
            compare_topics: Vec::new(),
            view: MarketIndicesView::Grid,
            group_by_category: true,
            collapsed_categories: Vec::new(),
            sort: None,
            heatmap_sizing: HeatmapSizing::Equal,
            compare_axis: CompareAxis::Clock,
        }
    }
}

impl MarketIndicesConfig {
    pub fn new(
        selection: Vec<SelectedMarketIndex>,
        pinned: Vec<MarketIndexTopic>,
        compare_topics: Vec<MarketIndexTopic>,
        view: MarketIndicesView,
        group_by_category: bool,
        collapsed_categories: Vec<SmolStr>,
        sort: Option<MarketIndicesSort>,
        heatmap_sizing: HeatmapSizing,
        compare_axis: CompareAxis,
    ) -> Result<Self, MarketIndicesDataError> {
        let normalized_selection = normalize_selection(&selection)?;
        let mut cfg = Self {
            selection: normalized_selection,
            pinned,
            compare_topics,
            view,
            group_by_category,
            collapsed_categories,
            sort,
            heatmap_sizing,
            compare_axis,
        };
        cfg.normalize_in_place();
        Ok(cfg)
    }

    pub fn selection(&self) -> &[SelectedMarketIndex] {
        &self.selection
    }

    pub const fn view(&self) -> MarketIndicesView {
        self.view
    }

    pub fn is_pinned(&self, topic: &MarketIndexTopic) -> bool {
        self.pinned.iter().any(|p| p == topic)
    }

    pub fn is_compared(&self, topic: &MarketIndexTopic) -> bool {
        self.compare_topics.iter().any(|c| c == topic)
    }

    pub fn is_category_collapsed(&self, category: &str) -> bool {
        self.collapsed_categories
            .iter()
            .any(|c| c.as_str() == category)
    }

    pub fn set_selection(&mut self, selection: Vec<SelectedMarketIndex>) {
        self.selection = selection;
        self.normalize_in_place();
    }

    pub fn toggle_pin(&mut self, topic: &MarketIndexTopic) -> bool {
        if !self.selection.iter().any(|s| &s.topic == topic) {
            return false;
        }
        if let Some(pos) = self.pinned.iter().position(|p| p == topic) {
            self.pinned.remove(pos);
            false
        } else {
            self.pinned.push(topic.clone());
            true
        }
    }

    pub fn toggle_pinned(&mut self, topic: &MarketIndexTopic) -> bool {
        self.toggle_pin(topic)
    }

    pub fn collapse_all(&mut self, categories: &[SmolStr]) {
        for cat in categories {
            let trimmed = cat.trim();
            if !trimmed.is_empty() && !self.is_category_collapsed(trimmed) {
                self.collapsed_categories.push(SmolStr::new(trimmed));
            }
        }
    }

    pub fn expand_all(&mut self) {
        self.collapsed_categories.clear();
    }

    pub fn reorder_selection(
        &mut self,
        from_topic: &MarketIndexTopic,
        to_topic: &MarketIndexTopic,
    ) -> bool {
        let Some(from_idx) = self.selection.iter().position(|s| &s.topic == from_topic) else {
            return false;
        };
        let Some(to_idx) = self.selection.iter().position(|s| &s.topic == to_topic) else {
            return false;
        };
        if from_idx == to_idx {
            return false;
        }
        let item = self.selection.remove(from_idx);
        self.selection.insert(to_idx, item);
        true
    }

    pub fn reconcile_auxiliary_lists(&mut self) {
        self.normalize_in_place();
    }

    pub fn toggle_compare(&mut self, topic: &MarketIndexTopic) -> Result<bool, usize> {
        if !self.selection.iter().any(|s| &s.topic == topic) {
            return Ok(false);
        }
        if let Some(pos) = self.compare_topics.iter().position(|c| c == topic) {
            self.compare_topics.remove(pos);
            return Ok(false);
        }
        if self.compare_topics.len() >= MAX_COMPARE_SERIES {
            return Err(MAX_COMPARE_SERIES);
        }
        self.compare_topics.push(topic.clone());
        Ok(true)
    }

    pub fn toggle_category_collapsed(&mut self, category: &str) -> bool {
        if let Some(pos) = self
            .collapsed_categories
            .iter()
            .position(|c| c.as_str() == category)
        {
            self.collapsed_categories.remove(pos);
            false
        } else {
            let trimmed = category.trim();
            if !trimmed.is_empty() {
                self.collapsed_categories.push(SmolStr::new(trimmed));
                true
            } else {
                false
            }
        }
    }

    pub fn normalize_in_place(&mut self) {
        let valid_topics: AHashSet<MarketIndexTopic> =
            self.selection.iter().map(|s| s.topic.clone()).collect();

        let mut seen_pinned = AHashSet::with_capacity(self.pinned.len());
        self.pinned
            .retain(|topic| valid_topics.contains(topic) && seen_pinned.insert(topic.clone()));

        let mut seen_compare = AHashSet::with_capacity(self.compare_topics.len());
        self.compare_topics
            .retain(|topic| valid_topics.contains(topic) && seen_compare.insert(topic.clone()));
        self.compare_topics.truncate(MAX_COMPARE_SERIES);

        let mut seen_collapsed = AHashSet::with_capacity(self.collapsed_categories.len());
        self.collapsed_categories.retain(|cat| {
            let trimmed = cat.trim();
            !trimmed.is_empty() && trimmed == cat.as_str() && seen_collapsed.insert(cat.clone())
        });
    }
}

impl WidgetConfig for MarketIndicesConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::new(2);
}

impl<'de> Deserialize<'de> for MarketIndicesConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default)]
            selection: Vec<SelectedMarketIndex>,
            #[serde(default)]
            pinned: Vec<MarketIndexTopic>,
            #[serde(default)]
            compare_topics: Vec<MarketIndexTopic>,
            #[serde(default)]
            view: MarketIndicesView,
            #[serde(default = "default_group_by_category")]
            group_by_category: bool,
            #[serde(default)]
            collapsed_categories: Vec<SmolStr>,
            #[serde(default)]
            sort: Option<MarketIndicesSort>,
            #[serde(default)]
            heatmap_sizing: HeatmapSizing,
            #[serde(default)]
            compare_axis: CompareAxis,
        }

        const fn default_group_by_category() -> bool {
            true
        }

        let wire = Wire::deserialize(deserializer)?;
        let selection = normalize_selection(&wire.selection).map_err(serde::de::Error::custom)?;
        let mut cfg = Self {
            selection,
            pinned: wire.pinned,
            compare_topics: wire.compare_topics,
            view: wire.view,
            group_by_category: wire.group_by_category,
            collapsed_categories: wire.collapsed_categories,
            sort: wire.sort,
            heatmap_sizing: wire.heatmap_sizing,
            compare_axis: wire.compare_axis,
        };
        cfg.normalize_in_place();
        Ok(cfg)
    }
}
