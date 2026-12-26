use ahash::AHashSet;
use kytrix_model::domains::LocalizedLabel;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

pub const MAX_SELECTION_COUNT: usize = 256;
pub const MAX_COMPARE_TOPICS: usize = 6;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SelectedIndexEntry {
    pub code: SmolStr,
    pub name: LocalizedLabel,
}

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

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Grid => "widget.market_indices.grid",
            Self::Table => "widget.market_indices.table",
            Self::Heatmap => "widget.market_indices.heatmap",
            Self::Compare => "widget.market_indices.compare",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortColumn {
    Name,
    Latest,
    Change,
    ChangePct,
    Status,
    UpdatedAt,
}

impl SortColumn {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Name => "widget.market_indices.sort.name",
            Self::Latest => "widget.market_indices.sort.latest",
            Self::Change => "widget.market_indices.sort.change",
            Self::ChangePct => "widget.market_indices.sort.change_percent",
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
    pub const fn toggle(self) -> Self {
        match self {
            Self::Desc => Self::Asc,
            Self::Asc => Self::Desc,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct TableSort {
    pub column: SortColumn,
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

    pub const fn i18n_key(self) -> &'static str {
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

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Clock => "widget.market_indices.compare_axis_clock",
            Self::SessionProgress => "widget.market_indices.compare_axis_progress",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketIndicesConfig {
    pub selection: Vec<SelectedIndexEntry>,
    pub pinned: Vec<SmolStr>,
    pub compare_topics: Vec<SmolStr>,
    pub view: MarketIndicesView,
    pub group_by_category: bool,
    pub collapsed_categories: Vec<SmolStr>,
    pub sort: Option<TableSort>,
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

impl WidgetConfig for MarketIndicesConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::new(3);
}

impl MarketIndicesConfig {
    pub fn validate(&mut self) {
        let mut seen_selection =
            AHashSet::with_capacity(self.selection.len().min(MAX_SELECTION_COUNT));
        let mut clean_selection = Vec::with_capacity(self.selection.len().min(MAX_SELECTION_COUNT));
        for mut entry in self.selection.drain(..) {
            let trimmed = entry.code.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.len() != entry.code.len() {
                entry.code = SmolStr::new(trimmed);
            }
            if seen_selection.insert(entry.code.clone()) {
                clean_selection.push(entry);
                if clean_selection.len() >= MAX_SELECTION_COUNT {
                    break;
                }
            }
        }
        self.selection = clean_selection;

        let mut seen_pinned = AHashSet::with_capacity(self.pinned.len());
        let mut clean_pinned = Vec::with_capacity(self.pinned.len());
        for code in self.pinned.drain(..) {
            let trimmed = code.trim();
            if trimmed.is_empty() || !seen_selection.contains(trimmed) {
                continue;
            }
            let normalized = if trimmed.len() == code.len() {
                code
            } else {
                SmolStr::new(trimmed)
            };
            if seen_pinned.insert(normalized.clone()) {
                clean_pinned.push(normalized);
            }
        }
        self.pinned = clean_pinned;

        let mut seen_compare =
            AHashSet::with_capacity(self.compare_topics.len().min(MAX_COMPARE_TOPICS));
        let mut clean_compare =
            Vec::with_capacity(self.compare_topics.len().min(MAX_COMPARE_TOPICS));
        for code in self.compare_topics.drain(..) {
            let trimmed = code.trim();
            if trimmed.is_empty() || !seen_selection.contains(trimmed) {
                continue;
            }
            let key = if trimmed.len() == code.len() {
                code
            } else {
                SmolStr::new(trimmed)
            };
            if seen_compare.insert(key.clone()) {
                clean_compare.push(key);
                if clean_compare.len() >= MAX_COMPARE_TOPICS {
                    break;
                }
            }
        }
        self.compare_topics = clean_compare;

        let mut seen_collapsed = AHashSet::with_capacity(self.collapsed_categories.len());
        let mut clean_collapsed = Vec::with_capacity(self.collapsed_categories.len());
        for cat in self.collapsed_categories.drain(..) {
            let trimmed = cat.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = if trimmed.len() == cat.len() {
                cat
            } else {
                SmolStr::new(trimmed)
            };
            if seen_collapsed.insert(normalized.clone()) {
                clean_collapsed.push(normalized);
            }
        }
        self.collapsed_categories = clean_collapsed;
    }
}
