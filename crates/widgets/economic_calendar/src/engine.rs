use std::{
    cmp::Ordering,
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};

use ahash::{AHashMap, AHashSet, AHasher};
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    CalendarDate, CalendarEvent, CalendarImportance, CalendarMetricValue, CalendarPolarity,
    EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::math::clamp_f32;

use crate::{
    clock::{event_utc_ms, local_date_and_hhmm, local_date_and_hhmm_from_utc_ms, local_today},
    config::{CategoryMask, EconomicCalendarConfig, ImportanceMask},
    countries::{
        COUNTRIES, CountryBitset, CountryMeta, STATIC_COUNTRY_COUNT, lookup_country,
        lookup_country_index, lookup_country_index_bytes,
    },
    format::format_surprise_delta,
};

pub const RANGE_CACHE_CAPACITY: usize = 8;
pub const RANGE_CACHE_TTL_MS: i64 = 5 * 60 * 1_000;
pub const DETAIL_CACHE_CAPACITY: usize = 64;
pub const DETAIL_CACHE_TTL_MS: i64 = 10 * 60 * 1_000;
const SURPRISE_EPSILON: f64 = 1e-9;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum BeatOutcome {
    Stronger,
    Weaker,
    Inline,
    #[default]
    Neutral,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReleaseChangeKind {
    ActualLanded,
    ActualRevised,
    PreviousRevised,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiffEventChange {
    pub event_id: SmolStr,
    pub series_id: Option<SmolStr>,
    pub beat_outcome: BeatOutcome,
    pub kind: ReleaseChangeKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapshotDiff {
    pub baseline_loaded: bool,
    pub landed_events: Vec<DiffEventChange>,
    pub invalidated_open_detail: bool,
    pub values_only_incremental: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowHeights {
    pub day_header: f32,
    pub now_divider: f32,
    pub event: f32,
}

impl RowHeights {
    pub const UNIFORM: Self = Self {
        day_header: 28.0,
        now_divider: 28.0,
        event: 28.0,
    };

    pub const NARROW: Self = Self {
        day_header: 28.0,
        now_divider: 24.0,
        event: 48.0,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayRow {
    DayHeader { date: CalendarDate, count: u32 },
    NowDivider { minute_epoch: i64 },
    Event(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DayHeaderMeta {
    pub row_index: usize,
    pub date: CalendarDate,
    pub count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyHeaderState {
    pub date: CalendarDate,
    pub count: u32,
    pub push_up_offset_y: f32,
}

#[derive(Clone, Debug, Default)]
pub struct PinIndex {
    series_set: AHashSet<SmolStr>,
    events_set: AHashSet<SmolStr>,
    cached_series: Vec<SmolStr>,
    cached_events: Vec<SmolStr>,
}

impl PinIndex {
    pub fn matches_config(&self, config: &EconomicCalendarConfig) -> bool {
        if self.cached_series.len() != config.pinned_series.len()
            || self.cached_events.len() != config.pinned_events.len()
        {
            return false;
        }
        self.cached_series
            .iter()
            .zip(&config.pinned_series)
            .all(|(a, b)| a == b)
            && self
                .cached_events
                .iter()
                .zip(&config.pinned_events)
                .all(|(a, b)| a == &b.event_id)
    }

    pub fn sync(&mut self, config: &EconomicCalendarConfig) {
        if self.matches_config(config) {
            return;
        }
        self.cached_series.clear();
        self.series_set.clear();
        for sid in &config.pinned_series {
            self.cached_series.push(sid.clone());
            self.series_set.insert(sid.clone());
        }
        self.cached_events.clear();
        self.events_set.clear();
        for entry in &config.pinned_events {
            self.cached_events.push(entry.event_id.clone());
            self.events_set.insert(entry.event_id.clone());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.series_set.is_empty() && self.events_set.is_empty()
    }

    pub fn is_pinned(&self, event_id: &str, series_id: Option<&str>) -> bool {
        if !self.series_set.is_empty()
            && let Some(sid) = series_id
            && self.series_set.contains(sid)
        {
            return true;
        }
        !self.events_set.is_empty() && self.events_set.contains(event_id)
    }
}

#[derive(Clone, Debug)]
pub struct IndexedEvent {
    pub raw: CalendarEvent,
    pub at_ms: Option<i64>,
    pub local_date: CalendarDate,
    pub local_hhmm: Option<(u8, u8)>,
    pub all_day: bool,
    pub country_idx: u16,
    pub country_upper: SmolStr,
    pub currency_upper: Option<SmolStr>,
    pub category_bit: u16,
    pub importance_bit: u8,
    pub search_haystack_lower: SmolStr,
    pub surprise_delta: Option<f64>,
    pub beat_outcome: BeatOutcome,
    pub surprise_display: Option<SmolStr>,
    pub has_revision: bool,
}

impl IndexedEvent {
    pub fn is_past_at(&self, now_i64: i64, today: CalendarDate) -> bool {
        if self.all_day {
            self.local_date < today
        } else {
            self.at_ms.is_some_and(|at| at <= now_i64)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FilterQuery {
    pub importances: ImportanceMask,
    pub categories: CategoryMask,
    pub country_bitset: CountryBitset,
    pub filter_by_countries: bool,
    pub upcoming_only: bool,
    pub pinned_only: bool,
    pub search_query_lower: SmolStr,
}

impl FilterQuery {
    pub fn from_config(
        config: &EconomicCalendarConfig,
        search_query: &str,
        extra_countries: &AHashMap<SmolStr, u16>,
    ) -> Self {
        let mut bitset = CountryBitset::EMPTY;
        let filter_by_countries = !config.countries.is_empty();
        if filter_by_countries {
            for code in &config.countries {
                if let Some(idx) = lookup_country_index(code.as_str()) {
                    bitset.set(idx);
                } else {
                    let upper = code.trim().to_ascii_uppercase();
                    if let Some(&idx) = extra_countries.get(upper.as_str()) {
                        bitset.set(idx);
                    }
                }
            }
        }
        Self {
            importances: config.importances,
            categories: config.categories,
            country_bitset: bitset,
            filter_by_countries,
            upcoming_only: config.upcoming_only,
            pinned_only: config.pinned_only,
            search_query_lower: SmolStr::new(search_query.trim().to_ascii_lowercase()),
        }
    }
}

pub fn compute_surprise(
    actual: Option<&CalendarMetricValue>,
    forecast: Option<&CalendarMetricValue>,
    polarity: CalendarPolarity,
) -> (Option<f64>, BeatOutcome, Option<SmolStr>) {
    let (Some(act), Some(fc)) = (actual, forecast) else {
        return (None, BeatOutcome::Neutral, None);
    };
    let (Some(a_num), Some(f_num)) = (act.numeric.get(), fc.numeric.get()) else {
        return (None, BeatOutcome::Neutral, None);
    };
    let delta = a_num - f_num;
    if !delta.is_finite() {
        return (None, BeatOutcome::Neutral, None);
    }
    let outcome = if delta.abs() <= SURPRISE_EPSILON {
        match polarity {
            CalendarPolarity::Neutral => BeatOutcome::Neutral,
            CalendarPolarity::HigherIsStronger | CalendarPolarity::LowerIsStronger => {
                BeatOutcome::Inline
            }
        }
    } else {
        match polarity {
            CalendarPolarity::Neutral => BeatOutcome::Neutral,
            CalendarPolarity::HigherIsStronger => {
                if delta > 0.0 {
                    BeatOutcome::Stronger
                } else {
                    BeatOutcome::Weaker
                }
            }
            CalendarPolarity::LowerIsStronger => {
                if delta < 0.0 {
                    BeatOutcome::Stronger
                } else {
                    BeatOutcome::Weaker
                }
            }
        }
    };
    let unit = act
        .unit
        .as_deref()
        .or(fc.unit.as_deref())
        .map(str::trim)
        .filter(|u| !u.is_empty());
    let display = format_surprise_delta(delta, unit);
    (Some(delta), outcome, Some(display))
}

fn contains_ascii_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|win| win == needle)
}

fn normalize_upper_smol(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    if !trimmed.bytes().any(|b| b.is_ascii_lowercase()) {
        return SmolStr::new(trimmed);
    }
    SmolStr::new(trimmed.to_ascii_uppercase())
}

fn build_search_haystack_lower_into(
    buf: &mut String,
    raw: &CalendarEvent,
    country_upper: &str,
    country_meta: Option<&CountryMeta>,
    currency_upper: Option<&str>,
) -> SmolStr {
    buf.clear();
    let alias_len = country_meta.map_or(0, |m| m.aliases_lower.len() + 1);
    let needed = raw.name.len()
        + country_upper.len()
        + currency_upper.map_or(0, str::len)
        + raw.reference.as_ref().map_or(0, |r| r.len())
        + alias_len
        + 8;
    if buf.capacity() < needed {
        buf.reserve(needed - buf.capacity());
    }
    buf.push_str(raw.name.as_str());
    buf.push(' ');
    buf.push_str(country_meta.map_or(country_upper, |m| m.code_lower));
    if let Some(cur) = currency_upper {
        buf.push(' ');
        buf.push_str(cur);
    }
    if let Some(reference) = &raw.reference {
        buf.push(' ');
        buf.push_str(reference.as_str());
    }
    buf.make_ascii_lowercase();
    if let Some(meta) = country_meta {
        buf.push(' ');
        buf.push_str(meta.aliases_lower);
    }
    SmolStr::new(buf.as_str())
}

fn build_search_haystack_lower(
    raw: &CalendarEvent,
    country_upper: &str,
    currency_upper: Option<&str>,
) -> SmolStr {
    let country_meta = lookup_country(country_upper);
    let mut buf = String::with_capacity(
        raw.name.len()
            + country_upper.len()
            + currency_upper.map_or(0, str::len)
            + raw.reference.as_ref().map_or(0, |r| r.len())
            + country_meta.map_or(0, |m| m.aliases_lower.len() + 1)
            + 8,
    );
    build_search_haystack_lower_into(&mut buf, raw, country_upper, country_meta, currency_upper)
}

pub fn compare_indexed_events(a: &IndexedEvent, b: &IndexedEvent) -> Ordering {
    a.local_date
        .cmp(&b.local_date)
        .then_with(|| (!a.all_day).cmp(&!b.all_day))
        .then_with(|| a.at_ms.cmp(&b.at_ms))
        .then_with(|| b.raw.importance.cmp(&a.raw.importance))
        .then_with(|| a.country_upper.cmp(&b.country_upper))
        .then_with(|| a.raw.name.cmp(&b.raw.name))
        .then_with(|| a.raw.event_id.cmp(&b.raw.event_id))
}

#[derive(Clone, Debug, Default)]
pub struct CalendarDataset {
    pub range_start: CalendarDate,
    pub range_end: CalendarDate,
    pub updated_at_ms: UnixMillis,
    pub events: Vec<IndexedEvent>,
    pub event_id_hashes: Vec<u64>,
    pub event_index_by_id: AHashMap<SmolStr, usize>,
    pub timed_events_by_at: Vec<(i64, usize)>,
    pub extra_countries: AHashMap<SmolStr, u16>,
    pub country_codes_present: Vec<SmolStr>,
    pub importance_counts: [usize; 4],
}

impl CalendarDataset {
    pub fn ingest(
        &mut self,
        range_start: CalendarDate,
        range_end: CalendarDate,
        updated_at_ms: UnixMillis,
        raw_events: &[CalendarEvent],
        zone: UtcOffset,
    ) {
        self.range_start = range_start;
        self.range_end = range_end;
        self.updated_at_ms = updated_at_ms;
        self.events.clear();
        self.event_index_by_id.clear();
        self.timed_events_by_at.clear();
        self.extra_countries.clear();
        self.country_codes_present.clear();
        self.importance_counts = [0; 4];

        if self.events.capacity() < raw_events.len() {
            self.events
                .reserve(raw_events.len() - self.events.capacity());
        }

        let mut next_extra_idx = STATIC_COUNTRY_COUNT as u16;
        let mut seen_countries = CountryBitset::EMPTY;
        let mut overflow_countries: Option<AHashSet<SmolStr>> = None;
        let mut haystack_buf = String::with_capacity(128);

        for raw in raw_events {
            let (country_idx, country_upper, country_meta) =
                if let Some(idx) = lookup_country_index_bytes(raw.country_code.as_bytes()) {
                    let meta = &COUNTRIES[usize::from(idx)];
                    (idx, SmolStr::new_static(meta.code), Some(meta))
                } else {
                    let country_upper = normalize_upper_smol(raw.country_code.as_str());
                    let idx = if let Some(&idx) = self.extra_countries.get(country_upper.as_str()) {
                        idx
                    } else if usize::from(next_extra_idx) < 256 {
                        let assigned = next_extra_idx;
                        next_extra_idx += 1;
                        self.extra_countries.insert(country_upper.clone(), assigned);
                        assigned
                    } else {
                        255
                    };
                    (idx, country_upper, None)
                };

            let currency_upper = raw.currency.and_then(|c| {
                if let Some(meta) = country_meta
                    && c.as_bytes() == meta.currency.as_bytes()
                {
                    return Some(SmolStr::new_static(meta.currency));
                }
                let normalized = normalize_upper_smol(c.as_str());
                (!normalized.is_empty()).then_some(normalized)
            });

            let secs = raw.seconds_of_day.map(|s| s.as_u32());
            let all_day = secs.is_none();
            let at_ms = if all_day {
                None
            } else {
                event_utc_ms(raw.date, secs)
            };
            let (local_date, local_hhmm) =
                local_date_and_hhmm_from_utc_ms(raw.date, secs, at_ms, zone);
            let (surprise_delta, beat_outcome, surprise_display) =
                compute_surprise(raw.actual(), raw.forecast(), raw.polarity);
            let has_revision = raw.revised_previous().is_some();
            let search_haystack_lower = build_search_haystack_lower_into(
                &mut haystack_buf,
                raw,
                country_upper.as_str(),
                country_meta,
                currency_upper.as_deref(),
            );

            if !country_upper.is_empty() {
                if country_idx < 255 {
                    if !seen_countries.contains(country_idx) {
                        seen_countries.set(country_idx);
                        self.country_codes_present.push(country_upper.clone());
                    }
                } else if overflow_countries
                    .get_or_insert_with(AHashSet::new)
                    .insert(country_upper.clone())
                {
                    self.country_codes_present.push(country_upper.clone());
                }
            }

            let imp_slot = match raw.importance {
                CalendarImportance::Unspecified => 0,
                CalendarImportance::Low => 1,
                CalendarImportance::Medium => 2,
                CalendarImportance::High => 3,
            };
            self.importance_counts[imp_slot] += 1;

            self.events.push(IndexedEvent {
                raw: raw.clone(),
                at_ms,
                local_date,
                local_hhmm,
                all_day,
                country_idx,
                country_upper,
                currency_upper,
                category_bit: CategoryMask::bit_for(raw.category),
                importance_bit: ImportanceMask::bit_for(raw.importance),
                search_haystack_lower,
                surprise_delta,
                beat_outcome,
                surprise_display,
                has_revision,
            });
        }

        self.events.sort_by(compare_indexed_events);
        self.country_codes_present.sort_unstable();
        self.rebuild_id_index();
    }

    pub fn regroup_timezone(&mut self, zone: UtcOffset) {
        for ev in &mut self.events {
            let (local_date, local_hhmm) = local_date_and_hhmm_from_utc_ms(
                ev.raw.date,
                ev.raw.seconds_of_day.map(|s| s.as_u32()),
                ev.at_ms,
                zone,
            );
            ev.local_date = local_date;
            ev.local_hhmm = local_hhmm;
        }
        self.events.sort_by(compare_indexed_events);
        self.rebuild_id_index();
    }

    pub fn get_by_id(&self, event_id: &str) -> Option<&IndexedEvent> {
        self.event_index_by_id
            .get(event_id)
            .and_then(|&idx| self.events.get(idx))
    }

    pub fn covers_range(&self, from: CalendarDate, to: CalendarDate) -> bool {
        self.range_start.is_valid()
            && self.range_end.is_valid()
            && from >= self.range_start
            && to <= self.range_end
    }

    fn rebuild_id_index(&mut self) {
        self.event_index_by_id.clear();
        let cap = self.event_index_by_id.capacity();
        if cap < self.events.len() {
            self.event_index_by_id.reserve(self.events.len() - cap);
        }
        self.event_id_hashes.clear();
        let hcap = self.event_id_hashes.capacity();
        if hcap < self.events.len() {
            self.event_id_hashes.reserve(self.events.len() - hcap);
        }
        self.timed_events_by_at.clear();
        let tcap = self.timed_events_by_at.capacity();
        if tcap < self.events.len() {
            self.timed_events_by_at.reserve(self.events.len() - tcap);
        }
        let mut prev_at = i64::MIN;
        let mut sorted = true;
        for (idx, ev) in self.events.iter().enumerate() {
            let mut hasher = AHasher::default();
            ev.raw.event_id.as_str().hash(&mut hasher);
            self.event_id_hashes.push(hasher.finish());
            self.event_index_by_id.insert(ev.raw.event_id.clone(), idx);
            if let Some(at) = ev.at_ms {
                if at < prev_at {
                    sorted = false;
                }
                prev_at = at;
                self.timed_events_by_at.push((at, idx));
            }
        }
        if !sorted {
            self.timed_events_by_at.sort_unstable_by_key(|&(at, _)| at);
        }
    }
}

#[derive(Clone, Debug)]
struct CacheEntry<K, V> {
    key: K,
    value: V,
    inserted_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct LruTtlCache<K, V> {
    capacity: usize,
    ttl_ms: i64,
    entries: Vec<CacheEntry<K, V>>,
}

impl<K: Eq, V: Clone> LruTtlCache<K, V> {
    pub fn new(capacity: usize, ttl_ms: i64) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            ttl_ms: ttl_ms.max(0),
            entries: Vec::with_capacity(cap),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn purge_expired(&mut self, now_ms: i64) {
        let ttl = self.ttl_ms;
        self.entries
            .retain(|entry| now_ms.saturating_sub(entry.inserted_at_ms) <= ttl);
    }

    pub fn get(&mut self, key: &K, now_ms: i64) -> Option<V> {
        let pos = self.entries.iter().position(|entry| &entry.key == key)?;
        if now_ms.saturating_sub(self.entries[pos].inserted_at_ms) > self.ttl_ms {
            self.entries.remove(pos);
            return None;
        }
        let last = self.entries.len() - 1;
        if pos != last {
            let entry = self.entries.remove(pos);
            self.entries.push(entry);
        }
        self.entries.last().map(|entry| entry.value.clone())
    }

    pub fn peek(&self, key: &K, now_ms: i64) -> Option<&V> {
        let entry = self.entries.iter().find(|entry| &entry.key == key)?;
        if now_ms.saturating_sub(entry.inserted_at_ms) > self.ttl_ms {
            return None;
        }
        Some(&entry.value)
    }

    pub fn insert(&mut self, key: K, value: V, now_ms: i64) {
        self.purge_expired(now_ms);
        if let Some(pos) = self.entries.iter().position(|entry| entry.key == key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.capacity {
            self.entries.remove(0);
        }
        self.entries.push(CacheEntry {
            key,
            value,
            inserted_at_ms: now_ms,
        });
    }

    pub fn invalidate_where(&mut self, mut predicate: impl FnMut(&K, &V) -> bool) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|entry| !predicate(&entry.key, &entry.value));
        before - self.entries.len()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActiveRangeSource {
    Live,
    RangeCache,
    NeedsFetch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NextUpKind {
    Pinned,
    Major,
}

#[derive(Clone, Copy, Debug)]
pub struct NextUpMatch<'a> {
    pub event: &'a IndexedEvent,
    pub kind: NextUpKind,
}

pub struct CalendarEngine {
    pub live_store: CalendarDataset,
    pub live_initialized: bool,
    pub range_store: Option<CalendarDataset>,
    pub range_cache: LruTtlCache<(CalendarDate, CalendarDate), Arc<EconomicCalendarRange>>,
    pub detail_cache: LruTtlCache<SmolStr, Arc<EconomicCalendarDetail>>,
    pub rows: Vec<DisplayRow>,
    pub row_offsets: Vec<f32>,
    pub row_heights: Vec<f32>,
    pub day_headers: Vec<DayHeaderMeta>,
    pub day_owner_of_row: Vec<u32>,
    pub total_height: f32,
    pub matched_events: usize,
    pub now_row_index: Option<usize>,
    pub active_is_live: bool,
    pub active_range: (CalendarDate, CalendarDate),
    pin_index: PinIndex,
    matched_indices_scratch: Vec<usize>,
    seen_words_scratch: Vec<u64>,
    changed_pairs_scratch: Vec<(usize, usize)>,
    view_rebuild_count: u64,
}

impl Default for CalendarEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl CalendarEngine {
    pub fn new() -> Self {
        Self {
            live_store: CalendarDataset::default(),
            live_initialized: false,
            range_store: None,
            range_cache: LruTtlCache::new(RANGE_CACHE_CAPACITY, RANGE_CACHE_TTL_MS),
            detail_cache: LruTtlCache::new(DETAIL_CACHE_CAPACITY, DETAIL_CACHE_TTL_MS),
            rows: Vec::new(),
            row_offsets: Vec::new(),
            row_heights: Vec::new(),
            day_headers: Vec::new(),
            day_owner_of_row: Vec::new(),
            total_height: 0.0,
            matched_events: 0,
            now_row_index: None,
            active_is_live: true,
            active_range: (CalendarDate::default(), CalendarDate::default()),
            pin_index: PinIndex::default(),
            matched_indices_scratch: Vec::new(),
            seen_words_scratch: Vec::new(),
            changed_pairs_scratch: Vec::new(),
            view_rebuild_count: 0,
        }
    }

    pub fn sync_pin_cache(&mut self, config: &EconomicCalendarConfig) {
        self.pin_index.sync(config);
    }

    pub fn pin_index_matches(&self, config: &EconomicCalendarConfig) -> bool {
        self.pin_index.matches_config(config)
    }

    pub fn is_pinned_fast(&self, event_id: &str, series_id: Option<&str>) -> bool {
        self.pin_index.is_pinned(event_id, series_id)
    }

    pub const fn view_rebuild_count(&self) -> u64 {
        self.view_rebuild_count
    }

    pub fn mark_reconnecting(&mut self) {
        self.live_initialized = false;
    }

    pub fn clear_live(&mut self) {
        self.live_store = CalendarDataset::default();
        self.live_initialized = false;
        if self.active_is_live {
            self.clear_view();
        }
    }

    pub fn clear_view(&mut self) {
        self.rows.clear();
        self.row_offsets.clear();
        self.row_heights.clear();
        self.day_headers.clear();
        self.day_owner_of_row.clear();
        self.total_height = 0.0;
        self.matched_events = 0;
        self.now_row_index = None;
    }

    pub fn ingest_live_snapshot(
        &mut self,
        snapshot: &EconomicCalendarSnapshot,
        zone: UtcOffset,
        open_detail_event_id: Option<&str>,
    ) -> SnapshotDiff {
        let mut diff = SnapshotDiff {
            baseline_loaded: !self.live_initialized,
            landed_events: Vec::new(),
            invalidated_open_detail: false,
            values_only_incremental: false,
        };

        if self.live_initialized && self.try_incremental_live_update(snapshot, zone, &mut diff) {
            self.invalidate_details_for_diff(&mut diff, open_detail_event_id);
            return diff;
        }

        let mut next_store = std::mem::take(&mut self.live_store);
        if self.live_initialized {
            for ev in &snapshot.events {
                let Some(prev) = next_store.get_by_id(ev.event_id.as_str()) else {
                    continue;
                };
                record_event_diff(&prev.raw, ev, &mut diff.landed_events);
            }
        }

        next_store.ingest(
            snapshot.window_start,
            snapshot.window_end,
            snapshot.updated_at_ms,
            &snapshot.events,
            zone,
        );
        self.live_store = next_store;
        self.live_initialized = true;

        self.invalidate_details_for_diff(&mut diff, open_detail_event_id);
        diff
    }

    fn try_incremental_live_update(
        &mut self,
        snapshot: &EconomicCalendarSnapshot,
        zone: UtcOffset,
        diff: &mut SnapshotDiff,
    ) -> bool {
        let n = snapshot.events.len();
        if snapshot.window_start != self.live_store.range_start
            || snapshot.window_end != self.live_store.range_end
            || n != self.live_store.events.len()
            || self.live_store.event_index_by_id.len() != n
        {
            return false;
        }

        let mut changed = std::mem::take(&mut self.changed_pairs_scratch);
        changed.clear();

        let mut aligned_mismatch_at = None;
        for (snap_idx, ev) in snapshot.events.iter().enumerate() {
            let store_ev = &self.live_store.events[snap_idx];
            if ev.event_id != store_ev.raw.event_id {
                aligned_mismatch_at = Some(snap_idx);
                break;
            }
            if *ev != store_ev.raw {
                if ev.country_code != store_ev.raw.country_code {
                    self.changed_pairs_scratch = changed;
                    return false;
                }
                changed.push((snap_idx, snap_idx));
            }
        }

        if let Some(start_idx) = aligned_mismatch_at {
            let words = n.div_ceil(64);
            let mut seen = std::mem::take(&mut self.seen_words_scratch);
            seen.resize(words, 0);
            seen.fill(0);
            let full_words = start_idx / 64;
            for word in seen.iter_mut().take(full_words) {
                *word = u64::MAX;
            }
            let rem = start_idx % 64;
            if rem > 0 {
                seen[full_words] = (1u64 << rem) - 1;
            }

            let mut ok = true;
            for (snap_idx, ev) in snapshot.events.iter().enumerate().skip(start_idx) {
                let Some(&store_idx) = self.live_store.event_index_by_id.get(ev.event_id.as_str())
                else {
                    ok = false;
                    break;
                };
                let word = store_idx >> 6;
                let mask = 1u64 << (store_idx & 63);
                if (seen[word] & mask) != 0 {
                    ok = false;
                    break;
                }
                seen[word] |= mask;
                let store_ev = &self.live_store.events[store_idx];
                if *ev != store_ev.raw {
                    if ev.country_code != store_ev.raw.country_code {
                        ok = false;
                        break;
                    }
                    changed.push((snap_idx, store_idx));
                }
            }
            self.seen_words_scratch = seen;
            if !ok {
                self.changed_pairs_scratch = changed;
                return false;
            }
        }

        let mut needs_resort = false;
        let mut structure_changed = false;
        for &(snap_idx, store_idx) in &changed {
            let next_raw = &snapshot.events[snap_idx];
            let slot = &mut self.live_store.events[store_idx];
            record_event_diff(&slot.raw, next_raw, &mut diff.landed_events);

            let time_changed = slot.raw.date != next_raw.date
                || slot.raw.seconds_of_day != next_raw.seconds_of_day;
            let imp_changed = slot.raw.importance != next_raw.importance;
            let cat_changed = slot.raw.category != next_raw.category;
            let haystack_changed = slot.raw.name != next_raw.name
                || slot.raw.currency != next_raw.currency
                || slot.raw.reference != next_raw.reference;
            let surprise_changed = slot.raw.actual() != next_raw.actual()
                || slot.raw.forecast() != next_raw.forecast()
                || slot.raw.polarity != next_raw.polarity;

            needs_resort |= time_changed || imp_changed || slot.raw.name != next_raw.name;
            structure_changed |= time_changed || imp_changed || cat_changed || haystack_changed;

            if time_changed {
                let secs = next_raw.seconds_of_day.map(|s| s.as_u32());
                let all_day = secs.is_none();
                slot.all_day = all_day;
                slot.at_ms = if all_day {
                    None
                } else {
                    event_utc_ms(next_raw.date, secs)
                };
                let (local_date, local_hhmm) = local_date_and_hhmm(next_raw.date, secs, zone);
                slot.local_date = local_date;
                slot.local_hhmm = local_hhmm;
            }
            if imp_changed {
                let old_slot = importance_slot(slot.raw.importance);
                let new_slot = importance_slot(next_raw.importance);
                self.live_store.importance_counts[old_slot] =
                    self.live_store.importance_counts[old_slot].saturating_sub(1);
                self.live_store.importance_counts[new_slot] += 1;
                slot.importance_bit = ImportanceMask::bit_for(next_raw.importance);
            }
            if cat_changed {
                slot.category_bit = CategoryMask::bit_for(next_raw.category);
            }
            if slot.raw.currency != next_raw.currency {
                slot.currency_upper = next_raw
                    .currency
                    .as_ref()
                    .map(|c| SmolStr::new(c.trim().to_ascii_uppercase()))
                    .filter(|c| !c.is_empty());
            }
            if haystack_changed {
                slot.search_haystack_lower = build_search_haystack_lower(
                    next_raw,
                    slot.country_upper.as_str(),
                    slot.currency_upper.as_deref(),
                );
            }
            if surprise_changed {
                let (delta, outcome, display) =
                    compute_surprise(next_raw.actual(), next_raw.forecast(), next_raw.polarity);
                slot.surprise_delta = delta;
                slot.beat_outcome = outcome;
                slot.surprise_display = display;
            }
            slot.has_revision = next_raw.revised_previous().is_some();
            slot.raw = next_raw.clone();
        }

        if needs_resort {
            self.live_store.events.sort_by(compare_indexed_events);
            self.live_store.rebuild_id_index();
        }

        diff.values_only_incremental = !needs_resort && !structure_changed;
        self.live_store.updated_at_ms = snapshot.updated_at_ms;
        self.changed_pairs_scratch = changed;
        true
    }

    fn invalidate_details_for_diff(
        &mut self,
        diff: &mut SnapshotDiff,
        open_detail_event_id: Option<&str>,
    ) {
        if diff.landed_events.is_empty() {
            return;
        }
        let open_series_id = open_detail_event_id
            .and_then(|eid| self.live_store.get_by_id(eid))
            .and_then(|ev| ev.raw.series_id.as_deref());

        for change in &diff.landed_events {
            let ev_id = change.event_id.as_str();
            let ser_id = change.series_id.as_deref();
            self.detail_cache.invalidate_where(|k, v| {
                k.as_str() == ev_id
                    || v.event_id.as_str() == ev_id
                    || ser_id
                        .is_some_and(|sid| k.as_str() == sid || v.series_id.as_deref() == Some(sid))
            });
            if let Some(open_id) = open_detail_event_id
                && (open_id == ev_id || (ser_id.is_some() && ser_id == open_series_id))
            {
                diff.invalidated_open_detail = true;
            }
        }
    }

    pub fn activate_range_from_cache_or_store(
        &mut self,
        from: CalendarDate,
        to: CalendarDate,
        zone: UtcOffset,
        now_ms: UnixMillis,
    ) -> ActiveRangeSource {
        if self.live_initialized && self.live_store.covers_range(from, to) {
            self.active_is_live = true;
            self.active_range = (from, to);
            return ActiveRangeSource::Live;
        }
        if let Some(cached) = self.range_cache.get(&(from, to), now_ms.as_i64()) {
            let mut store = self.range_store.take().unwrap_or_default();
            store.ingest(
                cached.from,
                cached.to,
                cached.fetched_at_ms,
                &cached.events,
                zone,
            );
            self.range_store = Some(store);
            self.active_is_live = false;
            self.active_range = (from, to);
            return ActiveRangeSource::RangeCache;
        }
        self.active_is_live = false;
        self.active_range = (from, to);
        ActiveRangeSource::NeedsFetch
    }

    pub fn ingest_fetched_range(
        &mut self,
        range: Arc<EconomicCalendarRange>,
        zone: UtcOffset,
        now_ms: UnixMillis,
    ) {
        let key = (range.from, range.to);
        self.range_cache
            .insert(key, Arc::clone(&range), now_ms.as_i64());
        let mut store = self.range_store.take().unwrap_or_default();
        store.ingest(
            range.from,
            range.to,
            range.fetched_at_ms,
            &range.events,
            zone,
        );
        self.range_store = Some(store);
        self.active_is_live = false;
        self.active_range = key;
    }

    pub fn active_dataset(&self) -> Option<&CalendarDataset> {
        if self.active_is_live {
            self.live_initialized.then_some(&self.live_store)
        } else {
            self.range_store.as_ref()
        }
    }

    pub fn regroup_timezone(&mut self, zone: UtcOffset) {
        if self.live_initialized {
            self.live_store.regroup_timezone(zone);
        }
        if let Some(range) = &mut self.range_store {
            range.regroup_timezone(zone);
        }
    }

    pub fn rebuild_view(
        &mut self,
        config: &EconomicCalendarConfig,
        search_query: &str,
        active_from: CalendarDate,
        active_to: CalendarDate,
        zone: UtcOffset,
        now_ms: UnixMillis,
        heights: RowHeights,
    ) {
        self.view_rebuild_count = self.view_rebuild_count.wrapping_add(1);
        self.active_range = (active_from, active_to);
        self.rows.clear();
        self.row_offsets.clear();
        self.row_heights.clear();
        self.day_headers.clear();
        self.day_owner_of_row.clear();
        self.total_height = 0.0;
        self.matched_events = 0;
        self.now_row_index = None;

        self.pin_index.sync(config);

        let dataset = if self.active_is_live {
            self.live_initialized.then_some(&self.live_store)
        } else {
            self.range_store.as_ref()
        };
        let Some(dataset) = dataset else {
            return;
        };

        let query = FilterQuery::from_config(config, search_query, &dataset.extra_countries);
        let needle = query.search_query_lower.as_bytes();
        let today = local_today(now_ms, zone);
        let now_i64 = now_ms.as_i64();

        let mut matched = std::mem::take(&mut self.matched_indices_scratch);
        matched.clear();
        for (idx, ev) in dataset.events.iter().enumerate() {
            if ev.local_date < active_from || ev.local_date > active_to {
                continue;
            }
            if (query.importances.bits() & ev.importance_bit) == 0 {
                continue;
            }
            if (query.categories.bits() & ev.category_bit) == 0 {
                continue;
            }
            if query.filter_by_countries && !query.country_bitset.contains(ev.country_idx) {
                continue;
            }
            if query.upcoming_only {
                let is_upcoming = match ev.at_ms {
                    Some(at) => at > now_i64,
                    None => ev.local_date >= today,
                };
                if !is_upcoming {
                    continue;
                }
            }
            if query.pinned_only
                && !self
                    .pin_index
                    .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
            {
                continue;
            }
            if !needle.is_empty()
                && !contains_ascii_bytes(ev.search_haystack_lower.as_bytes(), needle)
            {
                continue;
            }
            matched.push(idx);
        }

        self.matched_events = matched.len();
        if matched.is_empty() {
            self.matched_indices_scratch = matched;
            return;
        }

        let covers_today = active_from <= today && today <= active_to;
        let minute_epoch = now_i64.div_euclid(60_000);
        let mut cursor_y = 0.0_f32;
        let mut i = 0;
        let total = matched.len();

        while i < total {
            let day = dataset.events[matched[i]].local_date;
            let mut j = i + 1;
            while j < total && dataset.events[matched[j]].local_date == day {
                j += 1;
            }
            let day_count = (j - i) as u32;
            let owner_idx = self.day_headers.len() as u32;
            let header_row_idx = self.rows.len();

            self.day_headers.push(DayHeaderMeta {
                row_index: header_row_idx,
                date: day,
                count: day_count,
            });
            self.rows.push(DisplayRow::DayHeader {
                date: day,
                count: day_count,
            });
            self.row_offsets.push(cursor_y);
            self.row_heights.push(heights.day_header);
            self.day_owner_of_row.push(owner_idx);
            cursor_y += heights.day_header;

            let is_today = covers_today && day == today;
            let mut now_inserted = false;

            for &ev_idx in &matched[i..j] {
                if is_today && !now_inserted {
                    let ev = &dataset.events[ev_idx];
                    let is_upcoming_timed = ev.at_ms.is_some_and(|at| at > now_i64);
                    if is_upcoming_timed {
                        self.now_row_index = Some(self.rows.len());
                        self.rows.push(DisplayRow::NowDivider { minute_epoch });
                        self.row_offsets.push(cursor_y);
                        self.row_heights.push(heights.now_divider);
                        self.day_owner_of_row.push(owner_idx);
                        cursor_y += heights.now_divider;
                        now_inserted = true;
                    }
                }
                self.rows.push(DisplayRow::Event(ev_idx));
                self.row_offsets.push(cursor_y);
                self.row_heights.push(heights.event);
                self.day_owner_of_row.push(owner_idx);
                cursor_y += heights.event;
            }

            if is_today && !now_inserted {
                self.now_row_index = Some(self.rows.len());
                self.rows.push(DisplayRow::NowDivider { minute_epoch });
                self.row_offsets.push(cursor_y);
                self.row_heights.push(heights.now_divider);
                self.day_owner_of_row.push(owner_idx);
                cursor_y += heights.now_divider;
            }

            i = j;
        }

        self.total_height = cursor_y;
        self.matched_indices_scratch = matched;
    }

    pub fn row_event(&self, row_index: usize) -> Option<&IndexedEvent> {
        let DisplayRow::Event(ev_idx) = *self.rows.get(row_index)? else {
            return None;
        };
        self.active_dataset()?.events.get(ev_idx)
    }

    pub fn row_index_for_event_id(&self, event_id: &str) -> Option<usize> {
        let dataset = self.active_dataset()?;
        for (row_idx, row) in self.rows.iter().enumerate() {
            if let DisplayRow::Event(ev_idx) = *row
                && dataset
                    .events
                    .get(ev_idx)
                    .is_some_and(|ev| ev.raw.event_id.as_str() == event_id)
            {
                return Some(row_idx);
            }
        }
        None
    }

    pub fn visible_window(&self, scroll_y: f32, viewport_h: f32, overscan: usize) -> Range<usize> {
        let n = self.rows.len();
        if n == 0 {
            return 0..0;
        }
        let clamped_scroll = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let mut first = self
            .row_offsets
            .partition_point(|&y| y <= clamped_scroll)
            .saturating_sub(1);
        if first < n && self.row_offsets[first] + self.row_heights[first] <= clamped_scroll {
            first += 1;
        }
        let end_y = clamped_scroll + viewport_h.max(0.0);
        let last_excl = self.row_offsets.partition_point(|&y| y < end_y);
        first.saturating_sub(overscan)..last_excl.saturating_add(overscan).min(n)
    }

    pub fn initial_now_scroll_y(&self, viewport_h: f32) -> Option<f32> {
        let now_idx = self.now_row_index?;
        let mut context_events = 0usize;
        let mut anchor_idx = now_idx;
        let mut idx = now_idx;
        while idx > 0 {
            idx -= 1;
            match self.rows[idx] {
                DisplayRow::Event(_) => {
                    context_events += 1;
                    anchor_idx = idx;
                    if context_events >= 2 {
                        break;
                    }
                }
                DisplayRow::DayHeader { .. } => {
                    anchor_idx = idx;
                    break;
                }
                DisplayRow::NowDivider { .. } => break,
            }
        }
        if anchor_idx > 0 && matches!(self.rows[anchor_idx - 1], DisplayRow::DayHeader { .. }) {
            anchor_idx -= 1;
        }
        let max_scroll = (self.total_height - viewport_h.max(0.0)).max(0.0);
        let target = self.row_offsets.get(anchor_idx).copied().unwrap_or(0.0);
        Some(target.clamp(0.0, max_scroll))
    }

    pub fn sticky_day_header_at(&self, scroll_y: f32) -> Option<StickyHeaderState> {
        let n = self.rows.len();
        if n == 0 {
            return None;
        }
        let clamped = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let mut first = self
            .row_offsets
            .partition_point(|&y| y <= clamped)
            .saturating_sub(1);
        if first < n && self.row_offsets[first] + self.row_heights[first] <= clamped {
            first += 1;
        }
        if first >= n {
            first = n - 1;
        }
        let owner_idx = *self.day_owner_of_row.get(first)? as usize;
        let owner = *self.day_headers.get(owner_idx)?;
        let raw_header_h = self
            .row_heights
            .get(owner.row_index)
            .copied()
            .unwrap_or(28.0);
        let header_h = if raw_header_h.is_finite() {
            raw_header_h.max(0.0)
        } else {
            0.0
        };
        let push_up_offset_y = if let Some(next_header) = self.day_headers.get(owner_idx + 1) {
            let next_top_rel = self.row_offsets[next_header.row_index] - clamped;
            if next_top_rel < header_h {
                clamp_f32(next_top_rel - header_h, -header_h, 0.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        Some(StickyHeaderState {
            date: owner.date,
            count: owner.count,
            push_up_offset_y,
        })
    }

    pub fn next_up_event(
        &self,
        config: &EconomicCalendarConfig,
        now_ms: UnixMillis,
    ) -> Option<NextUpMatch<'_>> {
        if !self.live_initialized {
            return None;
        }
        let now_i64 = now_ms.as_i64();
        let timed = &self.live_store.timed_events_by_at;
        let start = timed.partition_point(|&(at, _)| at <= now_i64);
        if start >= timed.len() {
            return None;
        }
        let has_pins = !config.pinned_series.is_empty() || !config.pinned_events.is_empty();
        let use_pin_cache = has_pins && self.pin_index.matches_config(config);
        let mut best: Option<(&IndexedEvent, i64, bool)> = None;

        for &(at, ev_idx) in &timed[start..] {
            if let Some((_, best_at, _)) = best
                && at > best_at
            {
                break;
            }
            let ev = &self.live_store.events[ev_idx];
            if ev.raw.actual().is_some() {
                continue;
            }
            let is_pinned = if !has_pins {
                false
            } else if use_pin_cache {
                self.pin_index
                    .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
            } else {
                config.is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
            };
            let is_major = ev.raw.importance == CalendarImportance::High;
            if !is_pinned && !is_major {
                continue;
            }
            let replace = match best {
                None => true,
                Some((_, best_at, best_pinned)) => {
                    at < best_at || (at == best_at && is_pinned && !best_pinned)
                }
            };
            if replace {
                best = Some((ev, at, is_pinned));
            }
        }

        best.map(|(event, _, is_pinned)| NextUpMatch {
            event,
            kind: if is_pinned {
                NextUpKind::Pinned
            } else {
                NextUpKind::Major
            },
        })
    }

    pub fn has_imminent_live_events(&self, now_ms: UnixMillis, window_ms: i64) -> bool {
        if !self.live_initialized {
            return false;
        }
        let now_i64 = now_ms.as_i64();
        let cutoff = now_i64.saturating_add(window_ms.max(0));
        let timed = &self.live_store.timed_events_by_at;
        let start = timed.partition_point(|&(at, _)| at <= now_i64);
        timed.get(start).is_some_and(|&(at, _)| at <= cutoff)
    }

    pub fn has_upcoming_live_events(&self, now_ms: UnixMillis) -> bool {
        if !self.live_initialized {
            return false;
        }
        let now_i64 = now_ms.as_i64();
        let timed = &self.live_store.timed_events_by_at;
        let start = timed.partition_point(|&(at, _)| at <= now_i64);
        timed[start..]
            .iter()
            .any(|&(_, ev_idx)| self.live_store.events[ev_idx].raw.actual().is_none())
    }

    pub fn next_pre_release_alert_wake_ms(
        &self,
        config: &EconomicCalendarConfig,
        now_ms: UnixMillis,
    ) -> Option<i64> {
        if !self.live_initialized {
            return None;
        }
        if !config.alerts.toast_enabled && !config.alerts.sound_enabled {
            return None;
        }
        let lead_min = config.alerts.lead_time.minutes()?;
        let lead_ms = i64::from(lead_min) * 60_000;
        let now_i64 = now_ms.as_i64();
        let timed = &self.live_store.timed_events_by_at;
        let threshold = now_i64.saturating_add(lead_ms);
        let start = timed.partition_point(|&(at, _)| at <= threshold);
        for &(at, ev_idx) in &timed[start..] {
            if self.live_store.events[ev_idx].raw.actual().is_none() {
                return Some(at.saturating_sub(lead_ms));
            }
        }
        None
    }
}

const fn importance_slot(importance: CalendarImportance) -> usize {
    match importance {
        CalendarImportance::Unspecified => 0,
        CalendarImportance::Low => 1,
        CalendarImportance::Medium => 2,
        CalendarImportance::High => 3,
    }
}

fn record_event_diff(prev: &CalendarEvent, next: &CalendarEvent, out: &mut Vec<DiffEventChange>) {
    let actual_changed = prev.actual() != next.actual();
    let prev_changed =
        prev.previous() != next.previous() || prev.revised_previous() != next.revised_previous();

    if actual_changed {
        let kind = if prev.actual().is_none() && next.actual().is_some() {
            ReleaseChangeKind::ActualLanded
        } else {
            ReleaseChangeKind::ActualRevised
        };
        let (_, outcome, _) = compute_surprise(next.actual(), next.forecast(), next.polarity);
        out.push(DiffEventChange {
            event_id: next.event_id.clone(),
            series_id: next.series_id.clone(),
            beat_outcome: outcome,
            kind,
        });
    } else if prev_changed {
        out.push(DiffEventChange {
            event_id: next.event_id.clone(),
            series_id: next.series_id.clone(),
            beat_outcome: BeatOutcome::Neutral,
            kind: ReleaseChangeKind::PreviousRevised,
        });
    }
}
