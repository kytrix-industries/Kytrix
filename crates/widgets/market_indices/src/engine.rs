use std::{cmp::Ordering, sync::Arc};

use ahash::AHashMap;
use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::{
    calendar::CompiledMarketCalendar,
    domains::{MarketIndexAssetClass, MarketIndexIntradaySeries},
};
use smol_str::SmolStr;

use crate::{
    config::{
        MAX_COMPARE_SERIES, MarketIndicesConfig, MarketIndicesSort, MarketIndicesSortColumn,
        MarketIndicesView, SortDirection,
    },
    format::normalized_move,
    model::{
        IntradayBuffer, LocalizedMarketIndexName, MarketIndexDirection, MarketIndexQuote,
        MarketIndexTopic, MarketIndicesCatalog, ResolvedSessionState, SelectedMarketIndex,
        resolve_session_state,
    },
};

pub const SORT_THROTTLE_MS: i64 = 500;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct UniverseId(pub u16);

impl UniverseId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DirtyBitset {
    words: [u64; 4],
}

impl DirtyBitset {
    pub const fn empty() -> Self {
        Self { words: [0; 4] }
    }

    pub fn clear_all(&mut self) {
        self.words = [0; 4];
    }

    pub fn set(&mut self, id: UniverseId) {
        let idx = id.index();
        if idx < 256 {
            self.words[idx >> 6] |= 1u64 << (idx & 63);
        }
    }

    pub fn set_all(&mut self, count: usize) {
        self.clear_all();
        let capped = count.min(256);
        for i in 0..capped {
            self.words[i >> 6] |= 1u64 << (i & 63);
        }
    }

    pub fn test(&self, id: UniverseId) -> bool {
        let idx = id.index();
        idx < 256 && ((self.words[idx >> 6] >> (idx & 63)) & 1) != 0
    }

    pub fn any(&self) -> bool {
        self.words != [0; 4]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuotaStatus {
    Active,
    QuotaOverflow,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StatusFilter {
    #[default]
    All,
    Open,
    Closed,
}

impl StatusFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Open, Self::Closed];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.market_indices.filter_all",
            Self::Open => "widget.market_indices.filter_open",
            Self::Closed => "widget.market_indices.filter_closed",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DirectionFilter {
    #[default]
    All,
    Up,
    Down,
}

impl DirectionFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Up, Self::Down];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.market_indices.filter_all",
            Self::Up => "widget.market_indices.filter_up",
            Self::Down => "widget.market_indices.filter_down",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MarketIndicesFilter {
    pub search: SmolStr,
    pub category: Option<SmolStr>,
    pub status: StatusFilter,
    pub direction: DirectionFilter,
}

impl MarketIndicesFilter {
    pub fn active_count(&self) -> usize {
        usize::from(self.category.is_some())
            + usize::from(self.status != StatusFilter::All)
            + usize::from(self.direction != DirectionFilter::All)
    }

    pub fn is_active(&self) -> bool {
        !self.search.trim().is_empty() || self.active_count() > 0
    }

    pub fn reset(&mut self) {
        self.search = SmolStr::new_static("");
        self.category = None;
        self.status = StatusFilter::All;
        self.direction = DirectionFilter::All;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectedRow {
    CategoryHeader {
        code: SmolStr,
        name: LocalizedMarketIndexName,
        count: usize,
        collapsed: bool,
    },
    Item(UniverseId),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BreadthSummary {
    pub up: usize,
    pub flat: usize,
    pub down: usize,
    pub total: usize,
    pub open_markets: usize,
    pub total_calendar_markets: usize,
    pub top_gainer: Option<UniverseId>,
    pub top_loser: Option<UniverseId>,
    pub latest_ts_ms: Option<UnixMillis>,
    pub active_count: usize,
    pub overflow_count: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SessionRefreshOutcome {
    pub status_changed: bool,
    pub countdown_changed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompareSeries {
    pub id: UniverseId,
    pub color_index: usize,
    pub is_bond_yield: bool,
    pub version: u64,
    pub points: Vec<(i64, f64)>,
    pub last_norm_value: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompareResolution {
    pub revision: u64,
    pub series: Vec<CompareSeries>,
    pub has_bond_yield: bool,
    pub min_norm: f64,
    pub max_norm: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CompareSeriesKey {
    id: UniverseId,
    intraday_version: u64,
    quote_ts: Option<i64>,
    quote_last_bits: u64,
}

#[derive(Clone, Debug, Default)]
pub struct IngestResult {
    pub updated_count: usize,
    pub flashes: Vec<(MarketIndexTopic, MarketIndexDirection)>,
    pub order_changed: bool,
}

pub struct MarketIndicesEngine {
    topics: Vec<MarketIndexTopic>,
    topic_to_id: AHashMap<MarketIndexTopic, UniverseId>,
    names: Vec<LocalizedMarketIndexName>,
    categories: Vec<SmolStr>,
    category_names: AHashMap<SmolStr, LocalizedMarketIndexName>,
    asset_classes: Vec<MarketIndexAssetClass>,
    price_decimals: Vec<u8>,
    market_ids: Vec<Option<SmolStr>>,
    currencies: Vec<Option<SmolStr>>,
    featured: Vec<bool>,
    quotes: Vec<Option<MarketIndexQuote>>,
    intradays: Vec<IntradayBuffer>,
    sessions: Vec<ResolvedSessionState>,
    pinned: Vec<bool>,
    quota_status: Vec<QuotaStatus>,
    item_versions: Vec<u64>,
    dirty: DirtyBitset,
    active_topics: Arc<[MarketIndexTopic]>,
    overflow_count: usize,
    projected: Vec<ProjectedRow>,
    prev_projected_scratch: Vec<ProjectedRow>,
    movers_order: Vec<UniverseId>,
    movers_dirty: bool,
    breadth: BreadthSummary,
    compare: CompareResolution,
    compare_revision: u64,
    compare_key: [CompareSeriesKey; MAX_COMPARE_SERIES],
    compare_key_len: usize,
    compare_initialized: bool,
    last_sort_eval_ms: Option<i64>,
    sort_pending_throttle: bool,
    projection_dirty: bool,
    structural_projection_dirty: bool,
    projection_version: u64,
    scratch_ids: Vec<UniverseId>,
    scratch_groups: Vec<(SmolStr, Vec<UniverseId>)>,
}

impl Default for MarketIndicesEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MarketIndicesEngine {
    pub fn new() -> Self {
        Self {
            topics: Vec::new(),
            topic_to_id: AHashMap::new(),
            names: Vec::new(),
            categories: Vec::new(),
            category_names: AHashMap::new(),
            asset_classes: Vec::new(),
            price_decimals: Vec::new(),
            market_ids: Vec::new(),
            currencies: Vec::new(),
            featured: Vec::new(),
            quotes: Vec::new(),
            intradays: Vec::new(),
            sessions: Vec::new(),
            pinned: Vec::new(),
            quota_status: Vec::new(),
            item_versions: Vec::new(),
            dirty: DirtyBitset::empty(),
            active_topics: Arc::from([]),
            overflow_count: 0,
            projected: Vec::new(),
            prev_projected_scratch: Vec::new(),
            movers_order: Vec::new(),
            movers_dirty: true,
            breadth: BreadthSummary::default(),
            compare: CompareResolution::default(),
            compare_revision: 0,
            compare_key: [CompareSeriesKey {
                id: UniverseId(0),
                intraday_version: 0,
                quote_ts: None,
                quote_last_bits: 0,
            }; MAX_COMPARE_SERIES],
            compare_key_len: 0,
            compare_initialized: false,
            last_sort_eval_ms: None,
            sort_pending_throttle: false,
            projection_dirty: false,
            structural_projection_dirty: true,
            projection_version: 0,
            scratch_ids: Vec::new(),
            scratch_groups: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.topics.len()
    }

    pub fn is_empty(&self) -> bool {
        self.topics.is_empty()
    }

    pub fn id_of(&self, topic: &MarketIndexTopic) -> Option<UniverseId> {
        self.topic_to_id.get(topic).copied()
    }

    pub fn id_of_code(&self, code: &str) -> Option<UniverseId> {
        MarketIndexTopic::from_code(code).and_then(|t| self.id_of(&t))
    }

    pub fn topic(&self, id: UniverseId) -> &MarketIndexTopic {
        &self.topics[id.index()]
    }

    pub fn name(&self, id: UniverseId) -> &LocalizedMarketIndexName {
        &self.names[id.index()]
    }

    pub fn category_code(&self, id: UniverseId) -> &SmolStr {
        &self.categories[id.index()]
    }

    pub fn category_name(&self, code: &str) -> Option<&LocalizedMarketIndexName> {
        self.category_names.get(code)
    }

    pub fn asset_class(&self, id: UniverseId) -> MarketIndexAssetClass {
        self.asset_classes[id.index()]
    }

    pub fn price_decimals(&self, id: UniverseId) -> u8 {
        self.price_decimals[id.index()]
    }

    pub fn market_id(&self, id: UniverseId) -> Option<&str> {
        self.market_ids[id.index()].as_deref()
    }

    pub fn currency(&self, id: UniverseId) -> Option<&str> {
        self.currencies[id.index()].as_deref()
    }

    pub fn is_featured(&self, id: UniverseId) -> bool {
        self.featured[id.index()]
    }

    pub fn quote(&self, id: UniverseId) -> Option<MarketIndexQuote> {
        self.quotes[id.index()]
    }

    pub fn intraday(&self, id: UniverseId) -> &IntradayBuffer {
        &self.intradays[id.index()]
    }

    pub fn session(&self, id: UniverseId) -> &ResolvedSessionState {
        &self.sessions[id.index()]
    }

    pub fn is_pinned(&self, id: UniverseId) -> bool {
        self.pinned[id.index()]
    }

    pub fn quota_status(&self, id: UniverseId) -> QuotaStatus {
        self.quota_status[id.index()]
    }

    pub fn item_version(&self, id: UniverseId) -> u64 {
        self.item_versions[id.index()]
    }

    pub const fn dirty_bits(&self) -> &DirtyBitset {
        &self.dirty
    }

    pub fn clear_dirty_bits(&mut self) {
        self.dirty.clear_all();
    }

    pub fn active_topics(&self) -> &Arc<[MarketIndexTopic]> {
        &self.active_topics
    }

    pub const fn overflow_count(&self) -> usize {
        self.overflow_count
    }

    pub fn projected(&self) -> &[ProjectedRow] {
        &self.projected
    }

    pub fn movers_order(&self) -> &[UniverseId] {
        &self.movers_order
    }

    pub const fn breadth(&self) -> BreadthSummary {
        self.breadth
    }

    pub const fn compare(&self) -> &CompareResolution {
        &self.compare
    }

    pub const fn projection_version(&self) -> u64 {
        self.projection_version
    }

    pub const fn is_sort_pending_throttle(&self) -> bool {
        self.sort_pending_throttle
    }

    pub fn sync_universe(
        &mut self,
        config: &MarketIndicesConfig,
        catalog: Option<&MarketIndicesCatalog>,
        session_limit: Option<u32>,
        calendar: Option<&CompiledMarketCalendar>,
        now_ms: UnixMillis,
        seed_quotes: Option<&AHashMap<MarketIndexTopic, MarketIndexQuote>>,
        seed_intraday: Option<&AHashMap<MarketIndexTopic, MarketIndexIntradaySeries>>,
    ) {
        let mut old_quotes: AHashMap<MarketIndexTopic, MarketIndexQuote> =
            AHashMap::with_capacity(self.topics.len());
        let mut old_intradays: AHashMap<MarketIndexTopic, IntradayBuffer> =
            AHashMap::with_capacity(self.topics.len());
        for (idx, topic) in self.topics.drain(..).enumerate() {
            if let Some(q) = self.quotes[idx] {
                old_quotes.insert(topic.clone(), q);
            }
            if !self.intradays[idx].is_empty() || self.intradays[idx].prev_close_price != 0.0 {
                old_intradays.insert(topic, std::mem::take(&mut self.intradays[idx]));
            }
        }

        self.topic_to_id.clear();
        self.names.clear();
        self.categories.clear();
        self.category_names.clear();
        self.asset_classes.clear();
        self.price_decimals.clear();
        self.market_ids.clear();
        self.currencies.clear();
        self.featured.clear();
        self.quotes.clear();
        self.intradays.clear();
        self.sessions.clear();
        self.pinned.clear();
        self.quota_status.clear();
        self.item_versions.clear();

        if let Some(cat) = catalog {
            for c in cat.categories.iter() {
                self.category_names.insert(c.code.clone(), c.name.clone());
            }
        }

        let sel = config.selection();
        for (idx, item) in sel.iter().enumerate() {
            let id = UniverseId(idx as u16);
            self.topics.push(item.topic.clone());
            self.topic_to_id.insert(item.topic.clone(), id);
            self.names.push(item.name.clone());

            let desc = catalog.and_then(|c| c.descriptor_of(&item.topic));
            let cat_code = desc
                .map(|d| d.category.clone())
                .unwrap_or_else(|| SmolStr::new_static("other"));
            let ac = desc.map_or(MarketIndexAssetClass::EquityIndex, |d| d.asset_class);
            let dec = desc.map_or(2, |d| d.price_decimals);
            let mic = desc.and_then(|d| d.market_id.clone());
            let ccy = desc.and_then(|d| d.currency.clone());
            let feat = desc.is_some_and(|d| d.featured);

            self.categories.push(cat_code);
            self.asset_classes.push(ac);
            self.price_decimals.push(dec);
            self.market_ids.push(mic.clone());
            self.currencies.push(ccy);
            self.featured.push(feat);

            let quote = old_quotes
                .remove(&item.topic)
                .or_else(|| seed_quotes.and_then(|m| m.get(&item.topic).copied()));
            let mut intraday = old_intradays
                .remove(&item.topic)
                .unwrap_or_else(|| IntradayBuffer::new(ac));
            if intraday.is_empty()
                && let Some(wire_series) = seed_intraday.and_then(|m| m.get(&item.topic))
            {
                intraday.apply_series(wire_series, ac);
            }
            let session = resolve_session_state(
                calendar,
                mic.as_deref(),
                quote.map(|q| q.is_trading),
                now_ms,
            );
            let is_pin = config.is_pinned(&item.topic);

            self.quotes.push(quote);
            self.intradays.push(intraday);
            self.sessions.push(session);
            self.pinned.push(is_pin);
            self.quota_status.push(QuotaStatus::Active);
            self.item_versions.push(1);
        }

        self.recompute_quota_partition(session_limit);
        self.dirty.set_all(self.topics.len());
        self.last_sort_eval_ms = None;
        self.sort_pending_throttle = false;
        self.projection_dirty = true;
        self.structural_projection_dirty = true;
        self.movers_dirty = true;
        self.compare_initialized = false;
    }

    pub fn recompute_quota_partition(&mut self, session_limit: Option<u32>) {
        let count = self.topics.len();
        let limit = session_limit.map_or(usize::MAX, |l| l as usize);

        self.scratch_ids.clear();
        for (i, is_pin) in self.pinned.iter().enumerate() {
            if *is_pin {
                self.scratch_ids.push(UniverseId(i as u16));
            }
        }
        for (i, is_pin) in self.pinned.iter().enumerate() {
            if !*is_pin {
                self.scratch_ids.push(UniverseId(i as u16));
            }
        }

        let mut active_list = Vec::with_capacity(count.min(limit));
        let mut overflow = 0usize;
        for (rank, &id) in self.scratch_ids.iter().enumerate() {
            let status = if rank < limit {
                active_list.push(self.topics[id.index()].clone());
                QuotaStatus::Active
            } else {
                overflow += 1;
                QuotaStatus::QuotaOverflow
            };
            self.quota_status[id.index()] = status;
        }
        self.overflow_count = overflow;
        self.active_topics = active_list.into();
    }

    pub fn refresh_sessions(
        &mut self,
        calendar: Option<&CompiledMarketCalendar>,
        now_ms: UnixMillis,
    ) -> SessionRefreshOutcome {
        let mut outcome = SessionRefreshOutcome::default();
        for idx in 0..self.topics.len() {
            let mic = self.market_ids[idx].as_deref();
            let q_trading = self.quotes[idx].map(|q| q.is_trading);
            let next = resolve_session_state(calendar, mic, q_trading, now_ms);
            let prev = &mut self.sessions[idx];
            let structural_changed = prev.session_kind != next.session_kind
                || prev.is_open_like != next.is_open_like
                || prev.override_kind != next.override_kind
                || prev.override_reason != next.override_reason
                || prev.next_status != next.next_status
                || prev.tz_abbr != next.tz_abbr
                || prev.has_calendar != next.has_calendar;
            if structural_changed {
                *prev = next;
                self.item_versions[idx] = self.item_versions[idx].wrapping_add(1);
                self.dirty.set(UniverseId(idx as u16));
                outcome.status_changed = true;
            } else if prev.seconds_until_next != next.seconds_until_next
                || prev.local_hhmm != next.local_hhmm
            {
                prev.seconds_until_next = next.seconds_until_next;
                prev.local_hhmm = next.local_hhmm;
                outcome.countdown_changed = true;
            }
        }
        if outcome.status_changed {
            self.projection_dirty = true;
            self.structural_projection_dirty = true;
        }
        outcome
    }

    pub fn ingest_intraday_batch(&mut self, batch: &[MarketIndexIntradaySeries]) -> usize {
        let mut applied = 0usize;
        for series in batch {
            let Some(id) = self.id_of_code(series.code.as_str()) else {
                continue;
            };
            let idx = id.index();
            if self.quota_status[idx] == QuotaStatus::QuotaOverflow {
                continue;
            }
            let ac = self.asset_classes[idx];
            self.intradays[idx].apply_series(series, ac);
            self.item_versions[idx] = self.item_versions[idx].wrapping_add(1);
            self.dirty.set(id);
            applied += 1;
        }
        applied
    }

    pub fn ingest_quotes(
        &mut self,
        incoming: &[(MarketIndexTopic, MarketIndexQuote)],
        calendar: Option<&CompiledMarketCalendar>,
        now_ms: UnixMillis,
    ) -> IngestResult {
        let mut result = IngestResult::default();
        for (topic, quote) in incoming {
            let Some(&id) = self.topic_to_id.get(topic) else {
                continue;
            };
            let idx = id.index();
            if self.quota_status[idx] == QuotaStatus::QuotaOverflow {
                continue;
            }
            if let Some(prev) = self.quotes[idx] {
                if prev.timestamp > quote.timestamp || prev == *quote {
                    continue;
                }
                if (quote.last_price - prev.last_price).abs() > 1e-12 {
                    let dir = if quote.last_price > prev.last_price {
                        MarketIndexDirection::Up
                    } else {
                        MarketIndexDirection::Down
                    };
                    result.flashes.push((topic.clone(), dir));
                }
            }
            let ac = self.asset_classes[idx];
            let prev_open = self.sessions[idx].is_open_like;
            let prev_cal = self.sessions[idx].has_calendar;
            self.quotes[idx] = Some(*quote);
            self.intradays[idx].ingest_quote(quote, ac);
            let next_sess = resolve_session_state(
                calendar,
                self.market_ids[idx].as_deref(),
                Some(quote.is_trading),
                now_ms,
            );
            if next_sess.is_open_like != prev_open || next_sess.has_calendar != prev_cal {
                self.structural_projection_dirty = true;
            }
            self.sessions[idx] = next_sess;
            self.item_versions[idx] = self.item_versions[idx].wrapping_add(1);
            self.dirty.set(id);
            result.updated_count += 1;
        }
        if result.updated_count > 0 {
            self.projection_dirty = true;
            self.movers_dirty = true;
        }
        result
    }

    pub fn mark_projection_dirty(&mut self, force_sort_now: bool) {
        self.projection_dirty = true;
        self.structural_projection_dirty = true;
        if force_sort_now {
            self.last_sort_eval_ms = None;
            self.sort_pending_throttle = false;
        }
    }

    pub fn project_if_needed(
        &mut self,
        config: &MarketIndicesConfig,
        filter: &MarketIndicesFilter,
        locale: Locale,
        now_ms: UnixMillis,
        force: bool,
    ) -> bool {
        let now_i64 = now_ms.as_i64();
        let throttle_ready = match (config.sort, self.last_sort_eval_ms) {
            (Some(_), Some(prev)) => now_i64.saturating_sub(prev) >= SORT_THROTTLE_MS,
            _ => true,
        };
        if !force && !self.projection_dirty && !(self.sort_pending_throttle && throttle_ready) {
            return false;
        }

        let order_invariant_to_quotes = !force
            && !self.structural_projection_dirty
            && !self.sort_pending_throttle
            && filter.direction == DirectionFilter::All
            && config
                .sort
                .is_none_or(|s| s.column == MarketIndicesSortColumn::Name);
        if order_invariant_to_quotes {
            self.recompute_breadth_for_filtered();
            self.projection_dirty = false;
            if config.view == MarketIndicesView::Compare {
                self.ensure_movers_sorted();
            } else {
                self.movers_dirty = true;
            }
            return false;
        }

        std::mem::swap(&mut self.prev_projected_scratch, &mut self.projected);
        self.project_now(config, filter, locale, now_ms, throttle_ready || force);
        self.projection_dirty = false;
        self.structural_projection_dirty = false;
        let order_changed = self.projected != self.prev_projected_scratch;
        if order_changed {
            self.projection_version = self.projection_version.wrapping_add(1);
        }
        force || order_changed
    }

    fn recompute_breadth_for_filtered(&mut self) {
        let mut breadth = BreadthSummary {
            active_count: self.breadth.active_count,
            overflow_count: self.breadth.overflow_count,
            ..BreadthSummary::default()
        };
        let mut best_gainer: Option<(UniverseId, f64)> = None;
        let mut best_loser: Option<(UniverseId, f64)> = None;
        for &id in &self.movers_order {
            let idx = id.index();
            let sess = &self.sessions[idx];
            breadth.total += 1;
            if sess.has_calendar {
                breadth.total_calendar_markets += 1;
                if sess.is_open_like {
                    breadth.open_markets += 1;
                }
            }
            if let Some(q) = self.quotes[idx] {
                let ac = self.asset_classes[idx];
                match q.direction(ac) {
                    MarketIndexDirection::Up => breadth.up += 1,
                    MarketIndexDirection::Flat => breadth.flat += 1,
                    MarketIndexDirection::Down => breadth.down += 1,
                }
                if breadth
                    .latest_ts_ms
                    .is_none_or(|prev| q.timestamp.as_i64() > prev.as_i64())
                {
                    breadth.latest_ts_ms = Some(q.timestamp);
                }
                let norm = normalized_move(q, ac);
                if best_gainer.is_none_or(|(_, best)| norm > best) {
                    best_gainer = Some((id, norm));
                }
                if best_loser.is_none_or(|(_, best)| norm < best) {
                    best_loser = Some((id, norm));
                }
            } else {
                breadth.flat += 1;
            }
        }
        breadth.top_gainer = best_gainer.map(|(id, _)| id);
        breadth.top_loser = best_loser.map(|(id, _)| id);
        self.breadth = breadth;
    }

    pub fn ensure_movers_sorted(&mut self) {
        if !self.movers_dirty {
            return;
        }
        self.movers_dirty = false;
        let quotes = &self.quotes;
        self.movers_order.sort_by(|&a, &b| {
            let na = quotes[a.index()].map_or(f64::NEG_INFINITY, |q| {
                q.change_percent().unwrap_or(f64::NEG_INFINITY)
            });
            let nb = quotes[b.index()].map_or(f64::NEG_INFINITY, |q| {
                q.change_percent().unwrap_or(f64::NEG_INFINITY)
            });
            nb.total_cmp(&na).then_with(|| a.0.cmp(&b.0))
        });
    }

    fn project_now(
        &mut self,
        config: &MarketIndicesConfig,
        filter: &MarketIndicesFilter,
        locale: Locale,
        now_ms: UnixMillis,
        allow_sort: bool,
    ) {
        let trimmed = filter.search.trim();
        let needle_lower = if trimmed.is_empty() {
            String::new()
        } else {
            trimmed.to_lowercase()
        };
        let needle_is_ascii = needle_lower.is_ascii();
        let mut prev_rank: AHashMap<UniverseId, usize> = if config.sort.is_some() && !allow_sort {
            AHashMap::with_capacity(self.prev_projected_scratch.len())
        } else {
            AHashMap::new()
        };
        if config.sort.is_some() && !allow_sort {
            let mut rank = 0usize;
            for row in &self.prev_projected_scratch {
                if let ProjectedRow::Item(id) = row {
                    prev_rank.insert(*id, rank);
                    rank += 1;
                }
            }
        }

        self.scratch_ids.clear();
        self.movers_order.clear();

        let mut breadth = BreadthSummary::default();
        let mut best_gainer: Option<(UniverseId, f64)> = None;
        let mut best_loser: Option<(UniverseId, f64)> = None;

        for idx in 0..self.topics.len() {
            let id = UniverseId(idx as u16);
            if self.quota_status[idx] == QuotaStatus::Active {
                breadth.active_count += 1;
            } else {
                breadth.overflow_count += 1;
            }

            if let Some(ref cat_filter) = filter.category
                && &self.categories[idx] != cat_filter
            {
                continue;
            }
            let sess = &self.sessions[idx];
            match filter.status {
                StatusFilter::All => {}
                StatusFilter::Open if !sess.is_open_like => continue,
                StatusFilter::Closed if sess.is_open_like => continue,
                _ => {}
            }
            let q_opt = self.quotes[idx];
            let ac = self.asset_classes[idx];
            let dir = q_opt.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));
            match filter.direction {
                DirectionFilter::All => {}
                DirectionFilter::Up if dir != MarketIndexDirection::Up => continue,
                DirectionFilter::Down if dir != MarketIndexDirection::Down => continue,
                _ => {}
            }
            if !needle_lower.is_empty() {
                let code_hit = contains_icase(
                    self.topics[idx].code(),
                    needle_lower.as_str(),
                    needle_is_ascii,
                );
                let name_en_hit = code_hit
                    || contains_icase(
                        self.names[idx].en.as_str(),
                        needle_lower.as_str(),
                        needle_is_ascii,
                    );
                let name_zh_hit = name_en_hit
                    || contains_icase(
                        self.names[idx].zh.as_str(),
                        needle_lower.as_str(),
                        needle_is_ascii,
                    );
                let cat_hit = name_zh_hit
                    || contains_icase(
                        self.categories[idx].as_str(),
                        needle_lower.as_str(),
                        needle_is_ascii,
                    );
                if !cat_hit {
                    continue;
                }
            }

            self.scratch_ids.push(id);
            self.movers_order.push(id);

            breadth.total += 1;
            if sess.has_calendar {
                breadth.total_calendar_markets += 1;
                if sess.is_open_like {
                    breadth.open_markets += 1;
                }
            }
            if let Some(q) = q_opt {
                match dir {
                    MarketIndexDirection::Up => breadth.up += 1,
                    MarketIndexDirection::Flat => breadth.flat += 1,
                    MarketIndexDirection::Down => breadth.down += 1,
                }
                if breadth
                    .latest_ts_ms
                    .is_none_or(|prev| q.timestamp.as_i64() > prev.as_i64())
                {
                    breadth.latest_ts_ms = Some(q.timestamp);
                }
                let norm = normalized_move(q, ac);
                if best_gainer.is_none_or(|(_, best)| norm > best) {
                    best_gainer = Some((id, norm));
                }
                if best_loser.is_none_or(|(_, best)| norm < best) {
                    best_loser = Some((id, norm));
                }
            } else {
                breadth.flat += 1;
            }
        }

        breadth.top_gainer = best_gainer.map(|(id, _)| id);
        breadth.top_loser = best_loser.map(|(id, _)| id);
        self.breadth = breadth;

        self.movers_dirty = true;
        if config.view == MarketIndicesView::Compare {
            self.ensure_movers_sorted();
        }

        let mut pinned_rank: AHashMap<UniverseId, usize> =
            AHashMap::with_capacity(config.pinned.len());
        for (rank, topic) in config.pinned.iter().enumerate() {
            if let Some(id) = self.id_of(topic) {
                pinned_rank.insert(id, rank);
            }
        }

        if let Some(sort) = config.sort {
            if allow_sort {
                self.last_sort_eval_ms = Some(now_ms.as_i64());
                self.sort_pending_throttle = false;
            } else {
                self.sort_pending_throttle = true;
            }
            if allow_sort {
                self.sort_ids_in_place(sort, &pinned_rank, locale);
            } else if !prev_rank.is_empty() {
                self.scratch_ids.sort_by(|&a, &b| {
                    let ra = prev_rank.get(&a).copied().unwrap_or(usize::MAX);
                    let rb = prev_rank.get(&b).copied().unwrap_or(usize::MAX);
                    ra.cmp(&rb).then_with(|| a.0.cmp(&b.0))
                });
            }
        } else {
            self.sort_pending_throttle = false;
            self.scratch_ids.sort_by(|&a, &b| {
                let pa = pinned_rank.get(&a).copied();
                let pb = pinned_rank.get(&b).copied();
                match (pa, pb) {
                    (Some(ra), Some(rb)) => ra.cmp(&rb),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => a.0.cmp(&b.0),
                }
            });
        }

        self.projected.clear();
        if config.group_by_category && filter.category.is_none() {
            self.scratch_groups.clear();
            for &id in &self.scratch_ids {
                let cat = &self.categories[id.index()];
                if let Some((_, list)) = self.scratch_groups.iter_mut().find(|(c, _)| c == cat) {
                    list.push(id);
                } else {
                    self.scratch_groups.push((cat.clone(), vec![id]));
                }
            }
            for (cat_code, ids) in &self.scratch_groups {
                let cat_name = self
                    .category_names
                    .get(cat_code)
                    .cloned()
                    .unwrap_or_else(|| LocalizedMarketIndexName {
                        en: cat_code.clone(),
                        zh: cat_code.clone(),
                    });
                let collapsed = config.is_category_collapsed(cat_code.as_str());
                self.projected.push(ProjectedRow::CategoryHeader {
                    code: cat_code.clone(),
                    name: cat_name,
                    count: ids.len(),
                    collapsed,
                });
                if !collapsed {
                    for &id in ids {
                        self.projected.push(ProjectedRow::Item(id));
                    }
                }
            }
        } else {
            for &id in &self.scratch_ids {
                self.projected.push(ProjectedRow::Item(id));
            }
        }
    }

    fn sort_ids_in_place(
        &mut self,
        sort: MarketIndicesSort,
        pinned_rank: &AHashMap<UniverseId, usize>,
        locale: Locale,
    ) {
        let quotes = &self.quotes;
        let names = &self.names;
        let sessions = &self.sessions;
        let asset_classes = &self.asset_classes;
        self.scratch_ids.sort_by(|&a, &b| {
            let pa = pinned_rank.get(&a).copied();
            let pb = pinned_rank.get(&b).copied();
            let pin_cmp = match (pa, pb) {
                (Some(ra), Some(rb)) => ra.cmp(&rb),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            };
            if pin_cmp != Ordering::Equal {
                return pin_cmp;
            }

            let ord = match sort.column {
                MarketIndicesSortColumn::Name => names[a.index()]
                    .get(locale)
                    .cmp(names[b.index()].get(locale)),
                MarketIndicesSortColumn::Latest => {
                    let va = quotes[a.index()].map_or(f64::NAN, |q| q.last_price);
                    let vb = quotes[b.index()].map_or(f64::NAN, |q| q.last_price);
                    cmp_opt_f64(va, vb, sort.direction)
                }
                MarketIndicesSortColumn::Change => {
                    let va =
                        quotes[a.index()].map_or(f64::NAN, |q| q.change(asset_classes[a.index()]));
                    let vb =
                        quotes[b.index()].map_or(f64::NAN, |q| q.change(asset_classes[b.index()]));
                    cmp_opt_f64(va, vb, sort.direction)
                }
                MarketIndicesSortColumn::ChangePercent => {
                    let va = quotes[a.index()]
                        .and_then(|q| q.change_percent())
                        .unwrap_or(f64::NAN);
                    let vb = quotes[b.index()]
                        .and_then(|q| q.change_percent())
                        .unwrap_or(f64::NAN);
                    cmp_opt_f64(va, vb, sort.direction)
                }
                MarketIndicesSortColumn::Status => {
                    let sa = sessions[a.index()].is_open_like as u8;
                    let sb = sessions[b.index()].is_open_like as u8;
                    match sort.direction {
                        SortDirection::Desc => sb.cmp(&sa),
                        SortDirection::Asc => sa.cmp(&sb),
                    }
                }
                MarketIndicesSortColumn::UpdatedAt => {
                    let ta = quotes[a.index()].map_or(-1, |q| q.timestamp.as_i64());
                    let tb = quotes[b.index()].map_or(-1, |q| q.timestamp.as_i64());
                    match sort.direction {
                        SortDirection::Desc => tb.cmp(&ta),
                        SortDirection::Asc => ta.cmp(&tb),
                    }
                }
            };
            let directed = if matches!(sort.column, MarketIndicesSortColumn::Name) {
                match sort.direction {
                    SortDirection::Asc => ord,
                    SortDirection::Desc => ord.reverse(),
                }
            } else {
                ord
            };
            directed.then_with(|| a.0.cmp(&b.0))
        });
    }

    pub fn resolve_compare(&mut self, config: &MarketIndicesConfig) {
        self.resolve_compare_inner(config, true);
    }

    pub fn resolve_compare_if_needed(&mut self, config: &MarketIndicesConfig) -> bool {
        self.resolve_compare_inner(config, false)
    }

    fn resolve_compare_inner(&mut self, config: &MarketIndicesConfig, force: bool) -> bool {
        let mut chosen = [UniverseId(0); MAX_COMPARE_SERIES];
        let mut chosen_len = 0usize;
        for topic in &config.compare_topics {
            if let Some(id) = self.id_of(topic)
                && !chosen[..chosen_len].contains(&id)
            {
                chosen[chosen_len] = id;
                chosen_len += 1;
                if chosen_len >= MAX_COMPARE_SERIES {
                    break;
                }
            }
        }
        if chosen_len == 0 {
            for (idx, is_pin) in self.pinned.iter().enumerate() {
                if *is_pin && self.quota_status[idx] == QuotaStatus::Active {
                    let id = UniverseId(idx as u16);
                    if !chosen[..chosen_len].contains(&id) {
                        chosen[chosen_len] = id;
                        chosen_len += 1;
                    }
                    if chosen_len >= MAX_COMPARE_SERIES {
                        break;
                    }
                }
            }
            for (idx, status) in self.quota_status.iter().enumerate().take(self.topics.len()) {
                if chosen_len >= MAX_COMPARE_SERIES {
                    break;
                }
                if *status == QuotaStatus::Active {
                    let id = UniverseId(idx as u16);
                    if !chosen[..chosen_len].contains(&id) {
                        chosen[chosen_len] = id;
                        chosen_len += 1;
                    }
                }
            }
        }

        let mut next_key = [CompareSeriesKey {
            id: UniverseId(0),
            intraday_version: 0,
            quote_ts: None,
            quote_last_bits: 0,
        }; MAX_COMPARE_SERIES];
        for (slot, &id) in next_key[..chosen_len]
            .iter_mut()
            .zip(chosen[..chosen_len].iter())
        {
            let idx = id.index();
            *slot = CompareSeriesKey {
                id,
                intraday_version: self.intradays[idx].version(),
                quote_ts: self.quotes[idx].map(|q| q.timestamp.as_i64()),
                quote_last_bits: self.quotes[idx].map_or(0, |q| q.last_price.to_bits()),
            };
        }
        if !force
            && self.compare_initialized
            && self.compare_key_len == chosen_len
            && self.compare_key[..chosen_len] == next_key[..chosen_len]
        {
            return false;
        }
        self.compare_key = next_key;
        self.compare_key_len = chosen_len;
        self.compare_initialized = true;

        let mut series = Vec::with_capacity(chosen_len);
        let mut has_bond_yield = false;
        let mut min_norm = f64::INFINITY;
        let mut max_norm = f64::NEG_INFINITY;

        for (color_index, &id) in chosen[..chosen_len].iter().enumerate() {
            let idx = id.index();
            let ac = self.asset_classes[idx];
            let is_bond_yield = ac == MarketIndexAssetClass::BondYield;
            if is_bond_yield {
                has_bond_yield = true;
            }
            let buf = &self.intradays[idx];
            let version = buf.version();
            let mut pts = Vec::with_capacity(buf.len().max(1));

            let fallback_prev = self.quotes[idx].map_or(0.0, |q| q.prev_close_price);
            let raw_prev = if buf.prev_close_price.is_finite() && buf.prev_close_price != 0.0 {
                buf.prev_close_price
            } else {
                fallback_prev
            };
            let first_pt = buf.points().front().map(|p| p.price);
            let baseline = if is_bond_yield {
                if raw_prev.is_finite() && raw_prev != 0.0 {
                    Some(raw_prev)
                } else {
                    first_pt.filter(|p| p.is_finite())
                }
            } else if raw_prev.is_finite() && raw_prev > 0.0 {
                Some(raw_prev)
            } else {
                first_pt.filter(|p| p.is_finite() && *p > 0.0)
            };

            if let Some(base) = baseline {
                for pt in buf.points() {
                    let norm = if is_bond_yield {
                        (pt.price - base) * 100.0
                    } else {
                        ((pt.price - base) / base) * 100.0
                    };
                    if norm.is_finite() {
                        min_norm = min_norm.min(norm);
                        max_norm = max_norm.max(norm);
                        pts.push((pt.timestamp_ms.as_i64(), norm));
                    }
                }
                if pts.is_empty()
                    && let Some(q) = self.quotes[idx]
                {
                    let norm = if is_bond_yield {
                        (q.last_price - base) * 100.0
                    } else {
                        ((q.last_price - base) / base) * 100.0
                    };
                    if norm.is_finite() {
                        min_norm = min_norm.min(norm);
                        max_norm = max_norm.max(norm);
                        pts.push((q.timestamp.as_i64(), norm));
                    }
                }
            }

            let last_norm_value = pts.last().map_or(0.0, |(_, v)| *v);
            series.push(CompareSeries {
                id,
                color_index,
                is_bond_yield,
                version,
                points: pts,
                last_norm_value,
            });
        }

        if !min_norm.is_finite() || !max_norm.is_finite() {
            min_norm = -1.0;
            max_norm = 1.0;
        } else {
            min_norm = min_norm.min(0.0);
            max_norm = max_norm.max(0.0);
            if (max_norm - min_norm).abs() < 1e-6 {
                min_norm -= 0.5;
                max_norm += 0.5;
            }
        }

        self.compare_revision = self.compare_revision.wrapping_add(1);
        self.compare = CompareResolution {
            revision: self.compare_revision,
            series,
            has_bond_yield,
            min_norm,
            max_norm,
        };
        true
    }

    pub fn trim_selection_to_quota(
        &self,
        selection: &[SelectedMarketIndex],
        limit: u32,
    ) -> Vec<SelectedMarketIndex> {
        let cap = limit as usize;
        let mut out = Vec::with_capacity(cap.min(selection.len()));
        for (idx, item) in selection.iter().enumerate() {
            if out.len() >= cap {
                break;
            }
            if idx < self.pinned.len() && self.pinned[idx] {
                out.push(item.clone());
            }
        }
        for (idx, item) in selection.iter().enumerate() {
            if out.len() >= cap {
                break;
            }
            if idx >= self.pinned.len() || !self.pinned[idx] {
                out.push(item.clone());
            }
        }
        out
    }

    pub fn ordered_item_ids(&self) -> Vec<UniverseId> {
        self.projected
            .iter()
            .filter_map(|row| match row {
                ProjectedRow::Item(id) => Some(*id),
                ProjectedRow::CategoryHeader { .. } => None,
            })
            .collect()
    }
}

fn contains_icase(haystack: &str, needle_lower: &str, needle_is_ascii: bool) -> bool {
    if needle_is_ascii && haystack.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        return hb
            .windows(nb.len())
            .any(|w| w.iter().zip(nb).all(|(a, b)| a.to_ascii_lowercase() == *b));
    }
    haystack.to_lowercase().contains(needle_lower)
}

fn cmp_opt_f64(a: f64, b: f64, dir: SortDirection) -> Ordering {
    match (a.is_finite(), b.is_finite()) {
        (false, false) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (true, true) => match dir {
            SortDirection::Desc => b.total_cmp(&a),
            SortDirection::Asc => a.total_cmp(&b),
        },
    }
}

pub fn filter_catalog_indices_into(
    catalog: &MarketIndicesCatalog,
    scope: SelectorScope<'_>,
    query: &str,
    selected: &ahash::AHashSet<MarketIndexTopic>,
    out: &mut Vec<usize>,
) {
    out.clear();
    let needle = query.trim().to_lowercase();
    let has_needle = !needle.is_empty();
    if let SelectorScope::Category(cat) = scope {
        let Some(cat_idx) = catalog.category_index_of(cat) else {
            return;
        };
        for &idx in catalog.category_indices(cat_idx) {
            if !has_needle || catalog.index_matches_lower_query(idx, needle.as_str()) {
                out.push(idx);
            }
        }
        return;
    }

    for (idx, desc) in catalog.indices.iter().enumerate() {
        let in_scope = match scope {
            SelectorScope::All => true,
            SelectorScope::Featured => desc.featured,
            SelectorScope::Selected => selected.contains(&desc.index.topic),
            SelectorScope::Category(_) => unreachable!(),
        };
        if !in_scope {
            continue;
        }
        if has_needle && !catalog.index_matches_lower_query(idx, needle.as_str()) {
            continue;
        }
        out.push(idx);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectorScope<'a> {
    All,
    Featured,
    Selected,
    Category(&'a str),
}
