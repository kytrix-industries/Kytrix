use std::cmp::Ordering;

use ahash::{AHashMap, AHashSet};
use kytrix_model::{
    calendar::{MarketCalendarState, MarketSessionKind},
    domains::{LocalizedLabel, MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog},
};
use nucleo::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use smol_str::SmolStr;
use ui::math::clamp_f64;

use crate::{
    config::{
        MAX_COMPARE_TOPICS, MAX_SELECTION_COUNT, MarketIndicesConfig, MarketIndicesView,
        SelectedIndexEntry, SortColumn, SortDirection, TableSort,
    },
    flash::TickFlashTracker,
    model::{
        CalendarSessionCache, CatalogCategoryRecord, CategoryIdx, ComputedQuote, IntradayBuffer,
        MoveDirection, QuotaStatus, TopicIdx, TopicRecord,
    },
};

const LIVE_RESORT_THROTTLE_MS: i64 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusFilter {
    #[default]
    All,
    Open,
    ExtendedOrLunch,
    Closed,
}

impl StatusFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Open, Self::ExtendedOrLunch, Self::Closed];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::All => "widget.market_indices.filter_all",
            Self::Open => "widget.market_indices.filter_open",
            Self::ExtendedOrLunch => "widget.market_indices.filter_extended",
            Self::Closed => "widget.market_indices.filter_closed",
        }
    }

    pub const fn matches(self, status: MarketSessionKind) -> bool {
        match self {
            Self::All => true,
            Self::Open => matches!(status, MarketSessionKind::Open),
            Self::ExtendedOrLunch => matches!(
                status,
                MarketSessionKind::Pre
                    | MarketSessionKind::Lunch
                    | MarketSessionKind::Post
                    | MarketSessionKind::Overnight
            ),
            Self::Closed => matches!(status, MarketSessionKind::Closed),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirectionFilter {
    #[default]
    All,
    Up,
    Down,
}

impl DirectionFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Up, Self::Down];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::All => "widget.market_indices.filter_all",
            Self::Up => "widget.market_indices.filter_up",
            Self::Down => "widget.market_indices.filter_down",
        }
    }

    pub const fn matches(self, direction: MoveDirection) -> bool {
        match self {
            Self::All => true,
            Self::Up => matches!(direction, MoveDirection::Up),
            Self::Down => matches!(direction, MoveDirection::Down),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareToggleResult {
    Added,
    Removed,
    LimitReached,
    NotSelected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandRange {
    pub category: Option<CategoryIdx>,
    pub pinned: bool,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectedRow {
    CategoryHeader {
        category: CategoryIdx,
        count: usize,
        collapsed: bool,
    },
    Item {
        topic: TopicIdx,
        band_idx: usize,
        visible_pos: usize,
    },
}

#[derive(Default)]
pub struct ProjectionScratch {
    pub filtered_topics: Vec<TopicIdx>,
    pub bands: Vec<BandRange>,
    pub rows: Vec<ProjectedRow>,
    pub visible_items: Vec<TopicIdx>,
    pub item_bands: Vec<usize>,
    category_buckets: Vec<(Vec<TopicIdx>, Vec<TopicIdx>)>,
    global_pinned: Vec<TopicIdx>,
    global_unpinned: Vec<TopicIdx>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BreadthSummary {
    pub up: usize,
    pub flat: usize,
    pub down: usize,
    pub up_ratio: f32,
    pub top_gainer: Option<(TopicIdx, f64)>,
    pub top_loser: Option<(TopicIdx, f64)>,
    pub active_count: usize,
    pub overflow_count: usize,
    pub session_limit: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectorRail {
    #[default]
    All,
    Featured,
    Selected,
    Category(CategoryIdx),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailCount {
    pub rail: SelectorRail,
    pub selected: usize,
    pub total: usize,
}

pub struct SelectorDraft {
    draft_selected: Vec<SmolStr>,
    draft_set: AHashSet<SmolStr>,
    initial_pinned: Vec<SmolStr>,
    initial_compare: Vec<SmolStr>,
    active_rail: SelectorRail,
    query: SmolStr,
    highlighted_idx: usize,
    rail_scroll_px: f32,
    rows_scroll_px: f32,
    quota_feedback: Option<u32>,
    filtered_rows: Vec<TopicIdx>,
    rail_counts: Vec<RailCount>,
    matcher: Matcher,
    utf32_buf: Vec<char>,
    scored_scratch: Vec<(u32, TopicIdx)>,
}

impl SelectorDraft {
    pub fn open(engine: &MarketIndicesEngine) -> Self {
        let mut draft_selected = Vec::with_capacity(engine.config.selection.len());
        let mut draft_set = AHashSet::with_capacity(engine.config.selection.len());
        for entry in &engine.config.selection {
            if draft_set.insert(entry.code.clone()) {
                draft_selected.push(entry.code.clone());
            }
        }
        let mut draft = Self {
            draft_selected,
            draft_set,
            initial_pinned: engine.config.pinned.clone(),
            initial_compare: engine.config.compare_topics.clone(),
            active_rail: SelectorRail::All,
            query: SmolStr::new_static(""),
            highlighted_idx: 0,
            rail_scroll_px: 0.0,
            rows_scroll_px: 0.0,
            quota_feedback: None,
            filtered_rows: Vec::new(),
            rail_counts: Vec::new(),
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            utf32_buf: Vec::with_capacity(128),
            scored_scratch: Vec::new(),
        };
        draft.recompute(engine);
        draft
    }

    pub const fn active_rail(&self) -> SelectorRail {
        self.active_rail
    }

    pub fn query(&self) -> &str {
        self.query.as_str()
    }

    pub const fn highlighted_idx(&self) -> usize {
        self.highlighted_idx
    }

    pub const fn rail_scroll_px(&self) -> f32 {
        self.rail_scroll_px
    }

    pub const fn rows_scroll_px(&self) -> f32 {
        self.rows_scroll_px
    }

    pub fn set_rail_scroll_px(&mut self, px: f32) {
        self.rail_scroll_px = if px.is_finite() { px.max(0.0) } else { 0.0 };
    }

    pub fn set_rows_scroll_px(&mut self, px: f32) {
        self.rows_scroll_px = if px.is_finite() { px.max(0.0) } else { 0.0 };
    }

    pub const fn quota_feedback(&self) -> Option<u32> {
        self.quota_feedback
    }

    pub fn selected_count(&self) -> usize {
        self.draft_selected.len()
    }

    pub fn is_selected(&self, code: &str) -> bool {
        self.draft_set.contains(code)
    }

    pub fn filtered_rows(&self) -> &[TopicIdx] {
        &self.filtered_rows
    }

    pub fn rail_counts(&self) -> &[RailCount] {
        &self.rail_counts
    }

    pub fn set_rail(&mut self, engine: &MarketIndicesEngine, rail: SelectorRail) {
        if self.active_rail == rail {
            return;
        }
        self.active_rail = rail;
        self.highlighted_idx = 0;
        self.rows_scroll_px = 0.0;
        self.quota_feedback = None;
        self.recompute(engine);
    }

    pub fn set_query(&mut self, engine: &MarketIndicesEngine, query: SmolStr) {
        if self.query == query {
            return;
        }
        self.query = query;
        self.highlighted_idx = 0;
        self.rows_scroll_px = 0.0;
        self.recompute(engine);
    }

    pub fn search_all_categories(&mut self, engine: &MarketIndicesEngine) {
        self.active_rail = SelectorRail::All;
        self.highlighted_idx = 0;
        self.rows_scroll_px = 0.0;
        self.recompute(engine);
    }

    pub fn move_highlight(&mut self, delta: isize) {
        if self.filtered_rows.is_empty() {
            self.highlighted_idx = 0;
            return;
        }
        let max_idx = self.filtered_rows.len() - 1;
        let cur = self.highlighted_idx.min(max_idx) as isize;
        let next = (cur + delta).clamp(0, max_idx as isize) as usize;
        self.highlighted_idx = next;
    }

    pub fn toggle_highlighted(&mut self, engine: &MarketIndicesEngine) -> bool {
        let Some(&topic) = self.filtered_rows.get(self.highlighted_idx) else {
            return false;
        };
        self.toggle(engine, topic)
    }

    pub fn toggle(&mut self, engine: &MarketIndicesEngine, topic: TopicIdx) -> bool {
        let Some(rec) = engine.topic(topic) else {
            return false;
        };
        if self.draft_set.contains(rec.code.as_str()) {
            self.draft_set.remove(rec.code.as_str());
            self.draft_selected.retain(|c| c != &rec.code);
            self.quota_feedback = None;
            self.recompute_counts_only(engine);
            if self.active_rail == SelectorRail::Selected {
                self.recompute(engine);
            }
            return true;
        }

        let limit = engine.session_limit as usize;
        if self.draft_selected.len() >= limit {
            self.quota_feedback = Some(engine.session_limit);
            return false;
        }

        self.draft_set.insert(rec.code.clone());
        self.draft_selected.push(rec.code.clone());
        self.quota_feedback = None;
        self.recompute_counts_only(engine);
        true
    }

    pub fn select_category(&mut self, engine: &MarketIndicesEngine) -> usize {
        let limit = engine.session_limit as usize;
        let mut added = 0usize;
        let mut hit_limit = false;
        let targets: Vec<TopicIdx> = self.filtered_rows.clone();
        for topic in targets {
            let Some(rec) = engine.topic(topic) else {
                continue;
            };
            if self.draft_set.contains(rec.code.as_str()) {
                continue;
            }
            if self.draft_selected.len() >= limit {
                hit_limit = true;
                break;
            }
            self.draft_set.insert(rec.code.clone());
            self.draft_selected.push(rec.code.clone());
            added += 1;
        }
        self.quota_feedback = hit_limit.then_some(engine.session_limit);
        self.recompute_counts_only(engine);
        added
    }

    pub fn clear_category(&mut self, engine: &MarketIndicesEngine) -> usize {
        let mut removed = 0usize;
        for &topic in &self.filtered_rows {
            let Some(rec) = engine.topic(topic) else {
                continue;
            };
            if self.draft_set.remove(rec.code.as_str()) {
                removed += 1;
            }
        }
        if removed > 0 {
            self.draft_selected.retain(|c| self.draft_set.contains(c));
        }
        self.quota_feedback = None;
        if self.active_rail == SelectorRail::Selected {
            self.recompute(engine);
        } else {
            self.recompute_counts_only(engine);
        }
        removed
    }

    pub fn reset_defaults(&mut self, engine: &MarketIndicesEngine) {
        self.draft_selected.clear();
        self.draft_set.clear();
        let limit = (engine.session_limit as usize).min(MAX_SELECTION_COUNT);
        for rec in &engine.topics {
            if rec.featured
                && self.draft_selected.len() < limit
                && self.draft_set.insert(rec.code.clone())
            {
                self.draft_selected.push(rec.code.clone());
            }
        }
        self.quota_feedback = None;
        self.recompute(engine);
    }

    pub fn clear_all(&mut self, engine: &MarketIndicesEngine) {
        self.draft_selected.clear();
        self.draft_set.clear();
        self.quota_feedback = None;
        self.recompute(engine);
    }

    pub fn recompute(&mut self, engine: &MarketIndicesEngine) {
        self.recompute_counts_only(engine);
        self.filtered_rows.clear();
        self.scored_scratch.clear();

        let trimmed = self.query.trim();
        let has_query = !trimmed.is_empty();
        let pat =
            has_query.then(|| Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart));

        for rec in &engine.topics {
            let in_rail = match self.active_rail {
                SelectorRail::All => true,
                SelectorRail::Featured => rec.featured,
                SelectorRail::Selected => self.draft_set.contains(rec.code.as_str()),
                SelectorRail::Category(cat) => rec.category_idx == Some(cat),
            };
            if !in_rail {
                continue;
            }
            if let Some(ref pat) = pat {
                let mut best_score: Option<u32> = None;
                for field in [
                    rec.code.as_str(),
                    rec.name.en.as_str(),
                    rec.name.zh.as_str(),
                ] {
                    if field.is_empty() {
                        continue;
                    }
                    let hay = Utf32Str::new(field, &mut self.utf32_buf);
                    if let Some(s) = pat.score(hay, &mut self.matcher) {
                        best_score = Some(best_score.map_or(s, |cur| cur.max(s)));
                    }
                }
                if let Some(cat_idx) = rec.category_idx
                    && let Some(cat) = engine.category(cat_idx)
                {
                    for field in [cat.name.en.as_str(), cat.name.zh.as_str()] {
                        if field.is_empty() {
                            continue;
                        }
                        let hay = Utf32Str::new(field, &mut self.utf32_buf);
                        if let Some(s) = pat.score(hay, &mut self.matcher) {
                            best_score = Some(best_score.map_or(s, |cur| cur.max(s)));
                        }
                    }
                }
                if let Some(score) = best_score {
                    self.scored_scratch.push((score, rec.idx));
                }
            } else {
                self.filtered_rows.push(rec.idx);
            }
        }

        if has_query {
            self.scored_scratch
                .sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.0.cmp(&b.1.0)));
            self.filtered_rows
                .extend(self.scored_scratch.iter().map(|&(_, idx)| idx));
        }

        if self.filtered_rows.is_empty() {
            self.highlighted_idx = 0;
        } else if self.highlighted_idx >= self.filtered_rows.len() {
            self.highlighted_idx = self.filtered_rows.len() - 1;
        }
    }

    fn recompute_counts_only(&mut self, engine: &MarketIndicesEngine) {
        self.rail_counts.clear();
        let cat_len = engine.categories.len();
        let mut cat_totals = vec![0usize; cat_len];
        let mut cat_selected = vec![0usize; cat_len];
        let mut featured_total = 0usize;
        let mut featured_selected = 0usize;

        for rec in &engine.topics {
            let is_sel = self.draft_set.contains(rec.code.as_str());
            if rec.featured {
                featured_total += 1;
                if is_sel {
                    featured_selected += 1;
                }
            }
            if let Some(cat_idx) = rec.category_idx
                && let Some(slot) = cat_totals.get_mut(cat_idx.0 as usize)
            {
                *slot += 1;
                if is_sel {
                    cat_selected[cat_idx.0 as usize] += 1;
                }
            }
        }

        self.rail_counts.push(RailCount {
            rail: SelectorRail::All,
            selected: self.draft_selected.len(),
            total: engine.topics.len(),
        });
        self.rail_counts.push(RailCount {
            rail: SelectorRail::Featured,
            selected: featured_selected,
            total: featured_total,
        });
        self.rail_counts.push(RailCount {
            rail: SelectorRail::Selected,
            selected: self.draft_selected.len(),
            total: self.draft_selected.len(),
        });
        for cat in &engine.categories {
            let i = cat.idx.0 as usize;
            self.rail_counts.push(RailCount {
                rail: SelectorRail::Category(cat.idx),
                selected: cat_selected[i],
                total: cat_totals[i],
            });
        }
    }

    pub fn commit(self, engine: &mut MarketIndicesEngine) -> bool {
        let mut next_selection = Vec::with_capacity(self.draft_selected.len());
        for code in &self.draft_selected {
            let label = engine
                .code_to_topic
                .get(code.as_str())
                .and_then(|&idx| engine.topics.get(idx.0 as usize))
                .map(|t| t.name.clone())
                .unwrap_or_else(|| LocalizedLabel {
                    en: code.clone(),
                    zh: code.clone(),
                });
            next_selection.push(SelectedIndexEntry {
                code: code.clone(),
                name: label,
            });
        }

        let mut next_pinned = Vec::new();
        for code in &self.initial_pinned {
            if self.draft_set.contains(code.as_str()) {
                next_pinned.push(code.clone());
            }
        }

        let mut next_compare = Vec::new();
        for code in &self.initial_compare {
            if self.draft_set.contains(code.as_str()) {
                next_compare.push(code.clone());
            }
        }

        let changed = engine.config.selection != next_selection
            || engine.config.pinned != next_pinned
            || engine.config.compare_topics != next_compare;

        engine.config.selection = next_selection;
        engine.config.pinned = next_pinned;
        engine.config.compare_topics = next_compare;
        engine.config.validate();
        engine.sync_topic_flags_from_config();
        let _ = engine.recompute_quota();
        changed
    }
}

pub struct MarketIndicesEngine {
    pub config: MarketIndicesConfig,
    catalog: Option<MarketIndicesCatalog>,
    categories: Vec<CatalogCategoryRecord>,
    topics: Vec<TopicRecord>,
    code_to_topic: AHashMap<SmolStr, TopicIdx>,
    cat_to_idx: AHashMap<SmolStr, CategoryIdx>,
    selection_topics: Vec<TopicIdx>,
    session_limit: u32,
    active_codes: Vec<SmolStr>,
    calendar_cache: CalendarSessionCache,
    search_query: SmolStr,
    category_filter: Option<CategoryIdx>,
    status_filter: StatusFilter,
    direction_filter: DirectionFilter,
    scratch: ProjectionScratch,
    breadth: BreadthSummary,
    movers_order: Vec<TopicIdx>,
    last_sort_ms: i64,
    last_rank_by_topic: Vec<usize>,
    compare_sort: Option<TableSort>,
    compare_sort_dirty: bool,
    compare_last_sort_ms: i64,
    compare_last_rank_by_topic: Vec<usize>,
    hover_frozen: bool,
    sort_dirty: bool,
    projection_dirty: bool,
    projection_version: u64,
    data_version: u64,
}

impl MarketIndicesEngine {
    pub fn new(mut config: MarketIndicesConfig, session_limit: u32) -> Self {
        config.validate();
        Self {
            config,
            catalog: None,
            categories: Vec::new(),
            topics: Vec::new(),
            code_to_topic: AHashMap::new(),
            cat_to_idx: AHashMap::new(),
            selection_topics: Vec::new(),
            session_limit,
            active_codes: Vec::new(),
            calendar_cache: CalendarSessionCache::new(),
            search_query: SmolStr::new_static(""),
            category_filter: None,
            status_filter: StatusFilter::All,
            direction_filter: DirectionFilter::All,
            scratch: ProjectionScratch::default(),
            breadth: BreadthSummary {
                session_limit,
                up_ratio: 0.5,
                ..Default::default()
            },
            movers_order: Vec::new(),
            last_sort_ms: 0,
            last_rank_by_topic: Vec::new(),
            compare_sort: None,
            compare_sort_dirty: true,
            compare_last_sort_ms: 0,
            compare_last_rank_by_topic: Vec::new(),
            hover_frozen: false,
            sort_dirty: true,
            projection_dirty: false,
            projection_version: 0,
            data_version: 0,
        }
    }

    pub const fn projection_version(&self) -> u64 {
        self.projection_version
    }

    pub const fn data_version(&self) -> u64 {
        self.data_version
    }

    fn bump_data_version(&mut self) {
        self.data_version = self.data_version.wrapping_add(1).max(1);
    }

    pub fn mark_projection_dirty(&mut self) {
        self.projection_dirty = true;
    }

    pub fn take_projection_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.projection_dirty, false)
    }

    pub fn can_skip_project_on_quote(&self) -> bool {
        self.config.sort.is_none()
            && self.direction_filter == DirectionFilter::All
            && self.status_filter == StatusFilter::All
    }

    pub const fn session_limit(&self) -> u32 {
        self.session_limit
    }

    pub fn catalog(&self) -> Option<&MarketIndicesCatalog> {
        self.catalog.as_ref()
    }

    pub fn categories(&self) -> &[CatalogCategoryRecord] {
        &self.categories
    }

    pub fn category(&self, idx: CategoryIdx) -> Option<&CatalogCategoryRecord> {
        self.categories.get(idx.0 as usize)
    }

    pub fn category_idx_by_code(&self, code: &str) -> Option<CategoryIdx> {
        self.cat_to_idx.get(code).copied()
    }

    pub fn topics(&self) -> &[TopicRecord] {
        &self.topics
    }

    pub fn topic(&self, idx: TopicIdx) -> Option<&TopicRecord> {
        self.topics.get(idx.0 as usize)
    }

    pub fn topic_by_code(&self, code: &str) -> Option<&TopicRecord> {
        self.code_to_topic
            .get(code)
            .and_then(|&idx| self.topics.get(idx.0 as usize))
    }

    pub fn topic_idx_by_code(&self, code: &str) -> Option<TopicIdx> {
        self.code_to_topic.get(code).copied()
    }

    pub fn active_codes(&self) -> &[SmolStr] {
        &self.active_codes
    }

    pub fn search_query(&self) -> &str {
        self.search_query.as_str()
    }

    pub const fn category_filter(&self) -> Option<CategoryIdx> {
        self.category_filter
    }

    pub const fn status_filter(&self) -> StatusFilter {
        self.status_filter
    }

    pub const fn direction_filter(&self) -> DirectionFilter {
        self.direction_filter
    }

    pub const fn projection(&self) -> &ProjectionScratch {
        &self.scratch
    }

    pub const fn breadth(&self) -> &BreadthSummary {
        &self.breadth
    }

    pub fn movers_order(&self) -> &[TopicIdx] {
        &self.movers_order
    }

    pub const fn calendar_cache(&self) -> &CalendarSessionCache {
        &self.calendar_cache
    }

    pub fn has_active_filter(&self) -> bool {
        !self.search_query.trim().is_empty()
            || self.category_filter.is_some()
            || self.status_filter != StatusFilter::All
            || self.direction_filter != DirectionFilter::All
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(self.category_filter.is_some())
            + usize::from(self.status_filter != StatusFilter::All)
            + usize::from(self.direction_filter != DirectionFilter::All)
    }

    pub fn set_search_query(&mut self, query: SmolStr) -> bool {
        if self.search_query == query {
            return false;
        }
        self.search_query = query;
        self.sort_dirty = true;
        true
    }

    pub fn set_category_filter(&mut self, cat: Option<CategoryIdx>) -> bool {
        if self.category_filter == cat {
            return false;
        }
        self.category_filter = cat;
        self.sort_dirty = true;
        true
    }

    pub fn set_status_filter(&mut self, filter: StatusFilter) -> bool {
        if self.status_filter == filter {
            return false;
        }
        self.status_filter = filter;
        self.sort_dirty = true;
        true
    }

    pub fn set_direction_filter(&mut self, filter: DirectionFilter) -> bool {
        if self.direction_filter == filter {
            return false;
        }
        self.direction_filter = filter;
        self.sort_dirty = true;
        true
    }

    pub fn reset_filters(&mut self) -> bool {
        let had = self.has_active_filter();
        self.search_query = SmolStr::new_static("");
        self.category_filter = None;
        self.status_filter = StatusFilter::All;
        self.direction_filter = DirectionFilter::All;
        self.sort_dirty = true;
        had
    }

    pub fn set_hover_frozen(&mut self, frozen: bool) {
        self.hover_frozen = frozen;
    }

    pub fn set_session_limit(&mut self, limit: u32) -> bool {
        self.session_limit = limit;
        self.recompute_quota()
    }

    pub fn set_catalog(&mut self, catalog: MarketIndicesCatalog) -> bool {
        let mut prev_quotes: AHashMap<
            SmolStr,
            (
                Option<ComputedQuote>,
                Option<MarketIndexQuote>,
                IntradayBuffer,
            ),
        > = AHashMap::with_capacity(self.topics.len());
        for rec in self.topics.drain(..) {
            if rec.quote.is_some() || !rec.intraday.points.is_empty() {
                prev_quotes.insert(rec.code, (rec.quote, rec.raw_quote, rec.intraday));
            }
        }

        self.categories.clear();
        self.cat_to_idx.clear();
        for (idx, cat) in catalog.categories.iter().enumerate() {
            let cat_idx = CategoryIdx(idx as u16);
            self.cat_to_idx.insert(cat.code.clone(), cat_idx);
            self.categories.push(CatalogCategoryRecord {
                idx: cat_idx,
                code: cat.code.clone(),
                name: cat.name.clone(),
            });
        }

        self.code_to_topic.clear();
        self.topics.reserve(catalog.indices.len());
        for (idx, def) in catalog.indices.iter().enumerate() {
            let topic_idx = TopicIdx(idx as u32);
            let category_idx = self.cat_to_idx.get(def.category.as_str()).copied();
            let (quote, raw_quote, intraday) = prev_quotes.remove(def.code.as_str()).unwrap_or((
                None,
                None,
                IntradayBuffer::default(),
            ));
            let quote_trading = raw_quote.as_ref().map(|q| q.is_trading);
            let session = self
                .calendar_cache
                .resolve(def.market_id.as_deref(), quote_trading);
            self.code_to_topic.insert(def.code.clone(), topic_idx);
            self.topics.push(TopicRecord {
                idx: topic_idx,
                code: def.code.clone(),
                category_code: def.category.clone(),
                category_idx,
                name: def.name.clone(),
                asset_class: def.asset_class,
                price_decimals: def.price_decimals,
                market_id: def.market_id.map(|m| SmolStr::new(m.as_str())),
                currency: def.currency.map(|c| SmolStr::new(c.as_str())),
                featured: def.featured,
                selected: false,
                pinned: false,
                in_compare: false,
                quota: QuotaStatus::Active,
                quote,
                raw_quote,
                intraday,
                session,
            });
        }

        self.last_rank_by_topic
            .resize(self.topics.len(), usize::MAX);
        self.last_rank_by_topic.fill(usize::MAX);
        self.compare_last_rank_by_topic
            .resize(self.topics.len(), usize::MAX);
        self.compare_last_rank_by_topic.fill(usize::MAX);
        self.compare_sort_dirty = true;
        self.catalog = Some(catalog);
        self.sync_topic_flags_from_config();
        self.sort_dirty = true;
        self.recompute_quota()
    }

    pub fn apply_warm(&mut self, warm: crate::model::MarketIndicesWarm) {
        self.session_limit = warm.session_limit;
        if let Some(catalog) = warm.catalog {
            let _ = self.set_catalog(catalog);
        }
        for (code, q) in warm.quotes {
            if let Some(&idx) = self.code_to_topic.get(code.as_str())
                && let Some(rec) = self.topics.get_mut(idx.0 as usize)
            {
                let next_ver = rec.quote.map_or(1, |c| c.version.wrapping_add(1).max(1));
                if let Some(cq) = ComputedQuote::from_quote(&q, rec.asset_class, next_ver) {
                    rec.session = self
                        .calendar_cache
                        .resolve(rec.market_id.as_deref(), Some(q.is_trading));
                    rec.quote = Some(cq);
                    rec.raw_quote = Some(q);
                }
            }
        }
        for (code, series) in warm.intraday {
            if let Some(&idx) = self.code_to_topic.get(code.as_str())
                && let Some(rec) = self.topics.get_mut(idx.0 as usize)
            {
                rec.intraday.apply_series(&series);
            }
        }
        self.compare_last_rank_by_topic
            .resize(self.topics.len(), usize::MAX);
        self.compare_last_rank_by_topic.fill(usize::MAX);
        self.compare_sort_dirty = true;
        self.sort_dirty = true;
        self.bump_data_version();
    }

    pub fn snapshot_warm(&self, account_id: Option<SmolStr>) -> crate::model::MarketIndicesWarm {
        let mut quotes = AHashMap::new();
        let mut intraday = AHashMap::new();
        for rec in &self.topics {
            if !rec.selected {
                continue;
            }
            if let Some(q) = &rec.raw_quote {
                quotes.insert(rec.code.clone(), q.clone());
            }
            if !rec.intraday.points.is_empty() {
                intraday.insert(rec.code.clone(), rec.intraday.to_series(rec.code.clone()));
            }
        }
        crate::model::MarketIndicesWarm {
            account_id,
            catalog: self.catalog.clone(),
            session_limit: self.session_limit,
            quotes,
            intraday,
            selection_codes: self
                .config
                .selection
                .iter()
                .map(|e| e.code.clone())
                .collect(),
        }
    }

    pub fn sync_topic_flags_from_config(&mut self) {
        self.config.validate();
        for rec in &mut self.topics {
            rec.selected = false;
            rec.pinned = false;
            rec.in_compare = false;
        }
        self.selection_topics.clear();
        for entry in &self.config.selection {
            if let Some(&idx) = self.code_to_topic.get(entry.code.as_str())
                && let Some(rec) = self.topics.get_mut(idx.0 as usize)
            {
                rec.selected = true;
                self.selection_topics.push(idx);
            }
        }
        for code in &self.config.pinned {
            if let Some(&idx) = self.code_to_topic.get(code.as_str())
                && let Some(rec) = self.topics.get_mut(idx.0 as usize)
                && rec.selected
            {
                rec.pinned = true;
            }
        }
        for code in &self.config.compare_topics {
            if let Some(&idx) = self.code_to_topic.get(code.as_str())
                && let Some(rec) = self.topics.get_mut(idx.0 as usize)
                && rec.selected
            {
                rec.in_compare = true;
            }
        }
        self.bump_data_version();
    }

    pub fn recompute_quota(&mut self) -> bool {
        let limit = self.session_limit as usize;
        let mut next_active = Vec::with_capacity(limit.min(self.selection_topics.len()));
        let mut remaining = limit;

        for &idx in &self.selection_topics {
            let rec = &mut self.topics[idx.0 as usize];
            rec.quota = QuotaStatus::Overflow;
            if rec.pinned && remaining > 0 {
                rec.quota = QuotaStatus::Active;
                next_active.push(rec.code.clone());
                remaining -= 1;
            }
        }
        for &idx in &self.selection_topics {
            let rec = &mut self.topics[idx.0 as usize];
            if !rec.pinned && remaining > 0 {
                rec.quota = QuotaStatus::Active;
                next_active.push(rec.code.clone());
                remaining -= 1;
            }
        }

        let changed = self.active_codes != next_active;
        self.active_codes = next_active;
        self.bump_data_version();
        changed
    }

    pub fn ingest_quote(
        &mut self,
        quote: MarketIndexQuote,
        now_s: f64,
        reduce_motion: bool,
        flash: &mut TickFlashTracker,
    ) -> Option<TopicIdx> {
        let &idx = self.code_to_topic.get(quote.code.as_str())?;
        let rec = &mut self.topics[idx.0 as usize];
        let prev_price = rec.quote.map(|q| q.last_price);
        let next_ver = rec.quote.map_or(1, |q| q.version.wrapping_add(1).max(1));
        let computed = ComputedQuote::from_quote(&quote, rec.asset_class, next_ver)?;

        if let Some(prev) = prev_price
            && (computed.last_price - prev).abs() > 1e-12
        {
            flash.trigger(idx, computed.last_price > prev, now_s, reduce_motion);
        }

        rec.intraday.push_quote(&computed, rec.asset_class);
        if !rec.session.has_calendar {
            rec.session = self
                .calendar_cache
                .resolve(rec.market_id.as_deref(), Some(quote.is_trading));
        }
        rec.quote = Some(computed);
        rec.raw_quote = Some(quote);
        self.bump_data_version();
        Some(idx)
    }

    pub fn ingest_intraday(&mut self, series: MarketIndexIntradaySeries) -> Option<TopicIdx> {
        let &idx = self.code_to_topic.get(series.code.as_str())?;
        let rec = &mut self.topics[idx.0 as usize];
        rec.intraday.apply_series(&series);
        self.bump_data_version();
        Some(idx)
    }

    pub fn refresh_sessions(&mut self, cal_state: &MarketCalendarState, now_sec: i64) -> bool {
        if !self.calendar_cache.refresh_if_needed(cal_state, now_sec) {
            return false;
        }
        for rec in &mut self.topics {
            let quote_trading = rec.raw_quote.as_ref().map(|q| q.is_trading);
            rec.session = self
                .calendar_cache
                .resolve(rec.market_id.as_deref(), quote_trading);
        }
        self.bump_data_version();
        true
    }

    pub fn add_featured_defaults(&mut self) -> bool {
        let limit = (self.session_limit as usize).min(MAX_SELECTION_COUNT);
        if limit == 0 {
            return false;
        }
        let mut next = Vec::new();
        for rec in &self.topics {
            if rec.featured && next.len() < limit {
                next.push(SelectedIndexEntry {
                    code: rec.code.clone(),
                    name: rec.name.clone(),
                });
            }
        }
        if next.is_empty() {
            return false;
        }
        self.config.selection = next;
        self.config.validate();
        self.sync_topic_flags_from_config();
        let _ = self.recompute_quota();
        self.sort_dirty = true;
        true
    }

    pub fn trim_to_limit(&mut self) -> bool {
        let limit = self.session_limit as usize;
        if self.config.selection.len() <= limit {
            return false;
        }
        let active_set: AHashSet<SmolStr> = self.active_codes.iter().cloned().collect();
        self.config
            .selection
            .retain(|entry| active_set.contains(entry.code.as_str()));
        self.config.validate();
        self.sync_topic_flags_from_config();
        let _ = self.recompute_quota();
        self.sort_dirty = true;
        true
    }

    pub fn toggle_pin(&mut self, topic: TopicIdx) -> bool {
        let Some(rec) = self.topics.get(topic.0 as usize) else {
            return false;
        };
        if !rec.selected {
            return false;
        }
        let code = rec.code.clone();
        if let Some(pos) = self.config.pinned.iter().position(|c| c == &code) {
            self.config.pinned.remove(pos);
        } else {
            self.config.pinned.push(code);
        }
        self.sync_topic_flags_from_config();
        let _ = self.recompute_quota();
        self.sort_dirty = true;
        true
    }

    pub fn toggle_compare(&mut self, topic: TopicIdx) -> CompareToggleResult {
        let Some(rec) = self.topics.get(topic.0 as usize) else {
            return CompareToggleResult::NotSelected;
        };
        if !rec.selected {
            return CompareToggleResult::NotSelected;
        }
        let code = rec.code.clone();
        if let Some(pos) = self.config.compare_topics.iter().position(|c| c == &code) {
            self.config.compare_topics.remove(pos);
            self.sync_topic_flags_from_config();
            return CompareToggleResult::Removed;
        }
        if self.config.compare_topics.len() >= MAX_COMPARE_TOPICS {
            return CompareToggleResult::LimitReached;
        }
        self.config.compare_topics.push(code);
        self.sync_topic_flags_from_config();
        CompareToggleResult::Added
    }

    pub fn remove_topic(&mut self, topic: TopicIdx) -> bool {
        let Some(rec) = self.topics.get(topic.0 as usize) else {
            return false;
        };
        let code = rec.code.clone();
        let prev_len = self.config.selection.len();
        self.config.selection.retain(|e| e.code != code);
        if self.config.selection.len() == prev_len {
            return false;
        }
        self.config.validate();
        self.sync_topic_flags_from_config();
        let _ = self.recompute_quota();
        self.sort_dirty = true;
        true
    }

    pub fn set_group_by_category(&mut self, grouped: bool) -> bool {
        if self.config.group_by_category == grouped {
            return false;
        }
        self.config.group_by_category = grouped;
        self.sort_dirty = true;
        true
    }

    pub const fn compare_sort(&self) -> Option<TableSort> {
        self.compare_sort
    }

    pub fn cycle_compare_sort(&mut self, column: SortColumn) -> Option<TableSort> {
        let next = match self.compare_sort {
            Some(cur) if cur.column == column => match cur.direction {
                SortDirection::Desc => Some(TableSort {
                    column,
                    direction: SortDirection::Asc,
                }),
                SortDirection::Asc => None,
            },
            _ => Some(TableSort {
                column,
                direction: SortDirection::Desc,
            }),
        };
        self.compare_sort = next;
        self.compare_sort_dirty = true;
        next
    }

    pub fn is_category_collapsed(&self, cat: CategoryIdx) -> bool {
        self.categories
            .get(cat.0 as usize)
            .is_some_and(|c| self.config.collapsed_categories.contains(&c.code))
    }

    pub fn toggle_category_collapse(&mut self, cat: CategoryIdx) -> bool {
        let Some(cat_rec) = self.categories.get(cat.0 as usize) else {
            return false;
        };
        let code = cat_rec.code.clone();
        if let Some(pos) = self
            .config
            .collapsed_categories
            .iter()
            .position(|c| c == &code)
        {
            self.config.collapsed_categories.remove(pos);
            false
        } else {
            self.config.collapsed_categories.push(code);
            true
        }
    }

    pub fn are_all_categories_collapsed(&self) -> bool {
        if self.categories.is_empty() {
            return false;
        }
        let mut any_used = false;
        for &idx in &self.selection_topics {
            if let Some(cat_idx) = self.topics[idx.0 as usize].category_idx {
                any_used = true;
                if !self.is_category_collapsed(cat_idx) {
                    return false;
                }
            }
        }
        any_used
    }

    pub fn toggle_collapse_all(&mut self) -> bool {
        if self.are_all_categories_collapsed() {
            self.config.collapsed_categories.clear();
            false
        } else {
            self.config.collapsed_categories.clear();
            let mut used = AHashSet::new();
            for &idx in &self.selection_topics {
                if let Some(cat_idx) = self.topics[idx.0 as usize].category_idx
                    && used.insert(cat_idx)
                    && let Some(cat) = self.categories.get(cat_idx.0 as usize)
                {
                    self.config.collapsed_categories.push(cat.code.clone());
                }
            }
            true
        }
    }

    pub fn cycle_sort(&mut self, column: SortColumn) -> Option<TableSort> {
        let next = match self.config.sort {
            Some(cur) if cur.column == column => match cur.direction {
                SortDirection::Desc => Some(TableSort {
                    column,
                    direction: SortDirection::Asc,
                }),
                SortDirection::Asc => None,
            },
            _ => Some(TableSort {
                column,
                direction: SortDirection::Desc,
            }),
        };
        self.config.sort = next;
        self.sort_dirty = true;
        next
    }

    pub fn can_drag_reorder(&self, band_idx: usize) -> bool {
        self.config.sort.is_none()
            && !self.has_active_filter()
            && self
                .scratch
                .bands
                .get(band_idx)
                .is_some_and(|b| b.end.saturating_sub(b.start) >= 2)
    }

    pub fn reorder_within_band(
        &mut self,
        band_idx: usize,
        from_vis_pos: usize,
        to_vis_pos: usize,
    ) -> bool {
        if !self.can_drag_reorder(band_idx) {
            return false;
        }
        let band = self.scratch.bands[band_idx];
        let max_pos = band.end - 1;
        let from = from_vis_pos.clamp(band.start, max_pos);
        let to = to_vis_pos.clamp(band.start, max_pos);
        if from == to {
            return false;
        }

        let band_topics = &self.scratch.visible_items[band.start..band.end];
        let rel_from = from - band.start;
        let rel_to = to - band.start;
        let moved_topic = band_topics[rel_from];

        let mut band_set = AHashSet::with_capacity(band_topics.len());
        for &t in band_topics {
            band_set.insert(self.topics[t.0 as usize].code.clone());
        }
        let mut slot_positions = Vec::with_capacity(band_topics.len());
        for (sel_idx, entry) in self.config.selection.iter().enumerate() {
            if band_set.contains(entry.code.as_str()) {
                slot_positions.push(sel_idx);
            }
        }
        if slot_positions.len() != band_topics.len() {
            return false;
        }

        let mut reordered_entries: Vec<SelectedIndexEntry> = slot_positions
            .iter()
            .map(|&pos| self.config.selection[pos].clone())
            .collect();
        let moved_code = self.topics[moved_topic.0 as usize].code.clone();
        let Some(cur_rel) = reordered_entries.iter().position(|e| e.code == moved_code) else {
            return false;
        };
        let entry = reordered_entries.remove(cur_rel);
        reordered_entries.insert(rel_to, entry);
        for (&slot_pos, next_entry) in slot_positions.iter().zip(reordered_entries) {
            self.config.selection[slot_pos] = next_entry;
        }

        if band.pinned {
            let mut pin_slots = Vec::with_capacity(band_topics.len());
            for (pin_idx, code) in self.config.pinned.iter().enumerate() {
                if band_set.contains(code.as_str()) {
                    pin_slots.push(pin_idx);
                }
            }
            if pin_slots.len() == band_topics.len() {
                let mut reordered_pins: Vec<SmolStr> = pin_slots
                    .iter()
                    .map(|&pos| self.config.pinned[pos].clone())
                    .collect();
                if let Some(cur_pin_rel) = reordered_pins.iter().position(|c| c == &moved_code) {
                    let pin_code = reordered_pins.remove(cur_pin_rel);
                    reordered_pins.insert(rel_to, pin_code);
                    for (&slot_pos, next_code) in pin_slots.iter().zip(reordered_pins) {
                        self.config.pinned[slot_pos] = next_code;
                    }
                }
            }
        }

        self.sync_topic_flags_from_config();
        let _ = self.recompute_quota();
        true
    }

    pub const fn is_countdown_relevant(
        &self,
        inspector_open: bool,
        preview_has_countdown: bool,
    ) -> bool {
        inspector_open || preview_has_countdown
    }

    pub fn recompute_breadth_only(&mut self) {
        self.recompute_breadth_and_movers(false, 0, true);
    }

    pub fn recompute_breadth_and_movers(&mut self, is_zh: bool, now_ms: i64, force_resort: bool) {
        let mut up = 0usize;
        let mut flat = 0usize;
        let mut down = 0usize;
        let mut active_count = 0usize;
        let mut overflow_count = 0usize;
        let mut top_gainer: Option<(TopicIdx, f64)> = None;
        let mut top_loser: Option<(TopicIdx, f64)> = None;

        let update_movers = self.config.view == MarketIndicesView::Compare;
        if update_movers {
            self.movers_order.clear();
        }

        for &idx in &self.selection_topics {
            let rec = &self.topics[idx.0 as usize];
            match rec.quota {
                QuotaStatus::Active => active_count += 1,
                QuotaStatus::Overflow => overflow_count += 1,
            }
            if rec.quota == QuotaStatus::Active {
                if update_movers {
                    self.movers_order.push(idx);
                }
                if let Some(q) = rec.quote {
                    match q.direction {
                        MoveDirection::Up => {
                            up += 1;
                            if top_gainer.is_none_or(|(_, best)| q.normalized_move > best) {
                                top_gainer = Some((idx, q.normalized_move));
                            }
                        }
                        MoveDirection::Flat => flat += 1,
                        MoveDirection::Down => {
                            down += 1;
                            if top_loser.is_none_or(|(_, best)| q.normalized_move < best) {
                                top_loser = Some((idx, q.normalized_move));
                            }
                        }
                    }
                }
            }
        }

        let up_down_total = up + down;
        let up_ratio = if up_down_total == 0 {
            0.5
        } else {
            clamp_f64(up as f64 / up_down_total as f64, 0.0, 1.0) as f32
        };
        self.breadth = BreadthSummary {
            up,
            flat,
            down,
            up_ratio,
            top_gainer,
            top_loser,
            active_count,
            overflow_count,
            session_limit: self.session_limit,
        };

        if update_movers {
            self.sort_movers(is_zh, now_ms, force_resort);
        }
    }

    fn sort_movers(&mut self, is_zh: bool, now_ms: i64, force_resort: bool) {
        let should_resort = force_resort
            || (!self.hover_frozen
                && (self.compare_sort_dirty
                    || now_ms.saturating_sub(self.compare_last_sort_ms)
                        >= LIVE_RESORT_THROTTLE_MS));
        if should_resort {
            match self.compare_sort {
                None => {
                    self.movers_order.sort_unstable_by(|&a, &b| {
                        let ma = self.topics[a.0 as usize]
                            .quote
                            .map_or(f64::NEG_INFINITY, |q| q.normalized_move.abs());
                        let mb = self.topics[b.0 as usize]
                            .quote
                            .map_or(f64::NEG_INFINITY, |q| q.normalized_move.abs());
                        mb.total_cmp(&ma).then_with(|| a.0.cmp(&b.0))
                    });
                }
                Some(sort) => {
                    self.movers_order.sort_unstable_by(|&a, &b| {
                        let ra = &self.topics[a.0 as usize];
                        let rb = &self.topics[b.0 as usize];
                        compare_topics(ra, rb, sort.column, sort.direction, is_zh)
                            .then_with(|| a.0.cmp(&b.0))
                    });
                }
            }
            for (rank, &topic) in self.movers_order.iter().enumerate() {
                if let Some(slot) = self.compare_last_rank_by_topic.get_mut(topic.0 as usize) {
                    *slot = rank;
                }
            }
            self.compare_last_sort_ms = now_ms;
            self.compare_sort_dirty = false;
        } else {
            self.movers_order.sort_unstable_by(|&a, &b| {
                let ra = self
                    .compare_last_rank_by_topic
                    .get(a.0 as usize)
                    .copied()
                    .unwrap_or(usize::MAX);
                let rb = self
                    .compare_last_rank_by_topic
                    .get(b.0 as usize)
                    .copied()
                    .unwrap_or(usize::MAX);
                ra.cmp(&rb).then_with(|| a.0.cmp(&b.0))
            });
        }
    }

    pub fn project(&mut self, is_zh: bool, now_ms: i64, force_resort: bool) {
        self.scratch.filtered_topics.clear();
        self.scratch.bands.clear();
        self.scratch.rows.clear();
        self.scratch.visible_items.clear();
        self.scratch.item_bands.clear();

        let query_trimmed = self.search_query.trim();
        let has_query = !query_trimmed.is_empty();

        let mut up = 0usize;
        let mut flat = 0usize;
        let mut down = 0usize;
        let mut active_count = 0usize;
        let mut overflow_count = 0usize;
        let mut top_gainer: Option<(TopicIdx, f64)> = None;
        let mut top_loser: Option<(TopicIdx, f64)> = None;

        self.movers_order.clear();

        for &idx in &self.selection_topics {
            let rec = &self.topics[idx.0 as usize];
            match rec.quota {
                QuotaStatus::Active => active_count += 1,
                QuotaStatus::Overflow => overflow_count += 1,
            }
            if rec.quota == QuotaStatus::Active
                && let Some(q) = rec.quote
            {
                match q.direction {
                    MoveDirection::Up => {
                        up += 1;
                        if top_gainer.is_none_or(|(_, best)| q.normalized_move > best) {
                            top_gainer = Some((idx, q.normalized_move));
                        }
                    }
                    MoveDirection::Flat => flat += 1,
                    MoveDirection::Down => {
                        down += 1;
                        if top_loser.is_none_or(|(_, best)| q.normalized_move < best) {
                            top_loser = Some((idx, q.normalized_move));
                        }
                    }
                }
                self.movers_order.push(idx);
            } else if rec.quota == QuotaStatus::Active {
                self.movers_order.push(idx);
            }

            if let Some(cat_filter) = self.category_filter
                && rec.category_idx != Some(cat_filter)
            {
                continue;
            }
            if !self.status_filter.matches(rec.session.status) {
                continue;
            }
            if self.direction_filter != DirectionFilter::All {
                let Some(q) = rec.quote else {
                    continue;
                };
                if !self.direction_filter.matches(q.direction) {
                    continue;
                }
            }
            if has_query && !self.topic_matches_query(rec, query_trimmed, is_zh) {
                continue;
            }
            self.scratch.filtered_topics.push(idx);
        }

        let up_down_total = up + down;
        let up_ratio = if up_down_total == 0 {
            0.5
        } else {
            clamp_f64(up as f64 / up_down_total as f64, 0.0, 1.0) as f32
        };
        self.breadth = BreadthSummary {
            up,
            flat,
            down,
            up_ratio,
            top_gainer,
            top_loser,
            active_count,
            overflow_count,
            session_limit: self.session_limit,
        };

        self.sort_movers(is_zh, now_ms, force_resort);

        let should_resort_live = self.config.sort.is_some()
            && (force_resort
                || (!self.hover_frozen
                    && (self.sort_dirty
                        || now_ms.saturating_sub(self.last_sort_ms) >= LIVE_RESORT_THROTTLE_MS)));

        if self.config.group_by_category && !self.categories.is_empty() {
            let cat_len = self.categories.len();
            if self.scratch.category_buckets.len() < cat_len {
                self.scratch
                    .category_buckets
                    .resize_with(cat_len, || (Vec::new(), Vec::new()));
            }
            for (pin_b, unpin_b) in &mut self.scratch.category_buckets[..cat_len] {
                pin_b.clear();
                unpin_b.clear();
            }
            self.scratch.global_unpinned.clear();

            for &idx in &self.scratch.filtered_topics {
                let rec = &self.topics[idx.0 as usize];
                if let Some(cat_idx) = rec.category_idx
                    && (cat_idx.0 as usize) < cat_len
                {
                    let (pin_b, unpin_b) = &mut self.scratch.category_buckets[cat_idx.0 as usize];
                    if rec.pinned {
                        pin_b.push(idx);
                    } else {
                        unpin_b.push(idx);
                    }
                } else {
                    self.scratch.global_unpinned.push(idx);
                }
            }

            for cat_i in 0..cat_len {
                let cat_idx = CategoryIdx(cat_i as u16);
                let pin_len = self.scratch.category_buckets[cat_i].0.len();
                let unpin_len = self.scratch.category_buckets[cat_i].1.len();
                let total_cat = pin_len + unpin_len;
                if total_cat == 0 {
                    continue;
                }
                let collapsed = self.is_category_collapsed(cat_idx);
                self.scratch.rows.push(ProjectedRow::CategoryHeader {
                    category: cat_idx,
                    count: total_cat,
                    collapsed,
                });
                if collapsed {
                    continue;
                }

                let mut pin_b = std::mem::take(&mut self.scratch.category_buckets[cat_i].0);
                let mut unpin_b = std::mem::take(&mut self.scratch.category_buckets[cat_i].1);
                if let Some(sort) = self.config.sort {
                    self.sort_slice(&mut pin_b, sort, is_zh, should_resort_live);
                    self.sort_slice(&mut unpin_b, sort, is_zh, should_resort_live);
                }
                self.emit_band(Some(cat_idx), true, &pin_b);
                self.emit_band(Some(cat_idx), false, &unpin_b);
                self.scratch.category_buckets[cat_i].0 = pin_b;
                self.scratch.category_buckets[cat_i].1 = unpin_b;
            }

            if !self.scratch.global_unpinned.is_empty() {
                let mut uncategorized = std::mem::take(&mut self.scratch.global_unpinned);
                if let Some(sort) = self.config.sort {
                    self.sort_slice(&mut uncategorized, sort, is_zh, should_resort_live);
                }
                self.emit_band(None, false, &uncategorized);
                self.scratch.global_unpinned = uncategorized;
            }
        } else {
            self.scratch.global_pinned.clear();
            self.scratch.global_unpinned.clear();
            for &idx in &self.scratch.filtered_topics {
                if self.topics[idx.0 as usize].pinned {
                    self.scratch.global_pinned.push(idx);
                } else {
                    self.scratch.global_unpinned.push(idx);
                }
            }
            let mut pinned = std::mem::take(&mut self.scratch.global_pinned);
            let mut unpinned = std::mem::take(&mut self.scratch.global_unpinned);
            if let Some(sort) = self.config.sort {
                self.sort_slice(&mut pinned, sort, is_zh, should_resort_live);
                self.sort_slice(&mut unpinned, sort, is_zh, should_resort_live);
            }
            self.emit_band(None, true, &pinned);
            self.emit_band(None, false, &unpinned);
            self.scratch.global_pinned = pinned;
            self.scratch.global_unpinned = unpinned;
        }

        if should_resort_live {
            for (rank, &topic) in self.scratch.visible_items.iter().enumerate() {
                if let Some(slot) = self.last_rank_by_topic.get_mut(topic.0 as usize) {
                    *slot = rank;
                }
            }
            self.last_sort_ms = now_ms;
            self.sort_dirty = false;
        }
        self.projection_dirty = false;
        self.projection_version = self.projection_version.wrapping_add(1).max(1);
    }

    fn emit_band(&mut self, category: Option<CategoryIdx>, pinned: bool, items: &[TopicIdx]) {
        if items.is_empty() {
            return;
        }
        let band_idx = self.scratch.bands.len();
        let start = self.scratch.visible_items.len();
        for &topic in items {
            let visible_pos = self.scratch.visible_items.len();
            self.scratch.visible_items.push(topic);
            self.scratch.item_bands.push(band_idx);
            self.scratch.rows.push(ProjectedRow::Item {
                topic,
                band_idx,
                visible_pos,
            });
        }
        let end = self.scratch.visible_items.len();
        self.scratch.bands.push(BandRange {
            category,
            pinned,
            start,
            end,
        });
    }

    fn sort_slice(&self, items: &mut [TopicIdx], sort: TableSort, is_zh: bool, resort_live: bool) {
        if items.len() <= 1 {
            return;
        }
        if !resort_live {
            items.sort_unstable_by_key(|&idx| {
                self.last_rank_by_topic
                    .get(idx.0 as usize)
                    .copied()
                    .unwrap_or(usize::MAX)
            });
            return;
        }
        items.sort_unstable_by(|&a, &b| {
            let ra = &self.topics[a.0 as usize];
            let rb = &self.topics[b.0 as usize];
            compare_topics(ra, rb, sort.column, sort.direction, is_zh).then_with(|| a.0.cmp(&b.0))
        });
    }

    fn topic_matches_query(&self, rec: &TopicRecord, query: &str, is_zh: bool) -> bool {
        if contains_ignore_ascii_case(rec.code.as_str(), query)
            || contains_ignore_ascii_case(rec.name.en.as_str(), query)
            || contains_ignore_ascii_case(rec.name.zh.as_str(), query)
        {
            return true;
        }
        if let Some(cat_idx) = rec.category_idx
            && let Some(cat) = self.categories.get(cat_idx.0 as usize)
        {
            let localized_cat = if is_zh && !cat.name.zh.is_empty() {
                cat.name.zh.as_str()
            } else {
                cat.name.en.as_str()
            };
            if contains_ignore_ascii_case(localized_cat, query)
                || contains_ignore_ascii_case(cat.name.en.as_str(), query)
                || contains_ignore_ascii_case(cat.name.zh.as_str(), query)
            {
                return true;
            }
        }
        false
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    let h = haystack.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn compare_topics(
    a: &TopicRecord,
    b: &TopicRecord,
    col: SortColumn,
    dir: SortDirection,
    is_zh: bool,
) -> Ordering {
    let ord = match col {
        SortColumn::Name => a.localized_name(is_zh).cmp(b.localized_name(is_zh)),
        SortColumn::Latest => compare_opt_f64(
            a.quote.map(|q| q.last_price),
            b.quote.map(|q| q.last_price),
            dir,
        ),
        SortColumn::Change => {
            compare_opt_f64(a.quote.map(|q| q.delta), b.quote.map(|q| q.delta), dir)
        }
        SortColumn::ChangePct => compare_opt_f64(
            a.quote.map(|q| q.normalized_move),
            b.quote.map(|q| q.normalized_move),
            dir,
        ),
        SortColumn::Status => (a.session.status as u8).cmp(&(b.session.status as u8)),
        SortColumn::UpdatedAt => compare_opt_i64(
            a.quote.map(|q| q.timestamp_ms),
            b.quote.map(|q| q.timestamp_ms),
            dir,
        ),
    };
    match col {
        SortColumn::Latest | SortColumn::Change | SortColumn::ChangePct | SortColumn::UpdatedAt => {
            ord
        }
        SortColumn::Name | SortColumn::Status => match dir {
            SortDirection::Asc => ord,
            SortDirection::Desc => ord.reverse(),
        },
    }
}

fn compare_opt_f64(a: Option<f64>, b: Option<f64>, dir: SortDirection) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => {
            let ord = va.total_cmp(&vb);
            match dir {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_opt_i64(a: Option<i64>, b: Option<i64>, dir: SortDirection) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => {
            let ord = va.cmp(&vb);
            match dir {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}
