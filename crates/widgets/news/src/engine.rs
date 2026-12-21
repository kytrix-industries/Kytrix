use std::{cmp::Ordering, collections::VecDeque, ops::Range};

use ahash::{AHashMap, AHashSet};
use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::domains::{NewsItem, NewsSource};
use smallvec::SmallVec;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{math::clamp_f32, theme::Theme};

use crate::{
    clock::{LocalDate, local_date_and_hms},
    config::{NewsConfig, NewsViewMode, NewsWarm, WARM_MAX_ITEMS},
    text::{
        CompiledKeywordRules, DedupFingerprint, RowShapeKey, RowShapeSpec, compute_fingerprint,
        day_header_shape_for_mode, detect_breaking_marker, estimate_row_shape, extract_all_urls,
        fingerprints_match, fold_lowercase, push_folded_lowercase, text_translation_flags,
    },
    translation::{NewsTranslationController, TranslationEntryState},
};

pub const MAX_SESSION_ITEMS: usize = 1_000;
pub const MAX_PAUSED_STAGING: usize = 1_000;
pub const DEDUP_WINDOW_MS: i64 = 600_000;
pub const DEDUP_SCAN_CLUSTERS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
struct ChannelEntry {
    name: SmolStr,
    lower: SmolStr,
    count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelRegistry {
    entries: Vec<ChannelEntry>,
    by_lower: AHashMap<SmolStr, u16>,
}

impl ChannelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, raw_channel: &str) -> Option<u16> {
        let trimmed = raw_channel.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = SmolStr::new(trimmed.to_lowercase());
        if let Some(&id) = self.by_lower.get(&lower) {
            if let Some(entry) = self.entries.get_mut(usize::from(id)) {
                entry.count += 1;
            }
            return Some(id);
        }
        let id = u16::try_from(self.entries.len()).ok()?;
        self.entries.push(ChannelEntry {
            name: SmolStr::new(trimmed),
            lower: lower.clone(),
            count: 1,
        });
        self.by_lower.insert(lower, id);
        Some(id)
    }

    pub fn decrement(&mut self, id: u16) {
        if let Some(entry) = self.entries.get_mut(usize::from(id)) {
            entry.count = entry.count.saturating_sub(1);
        }
    }

    pub fn id_for(&self, channel_lower: &str) -> Option<u16> {
        self.by_lower.get(channel_lower).copied()
    }

    pub fn name_of(&self, id: u16) -> Option<&str> {
        self.entries.get(usize::from(id)).map(|e| e.name.as_str())
    }

    pub fn count_of(&self, id: u16) -> usize {
        self.entries.get(usize::from(id)).map_or(0, |e| e.count)
    }

    pub fn active_channels(&self) -> Vec<SmolStr> {
        let mut active: Vec<(usize, usize, &SmolStr)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.count > 0)
            .map(|(idx, e)| (e.count, idx, &e.name))
            .collect();
        active.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        active
            .into_iter()
            .map(|(_, _, name)| name.clone())
            .collect()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.by_lower.clear();
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClusterSource {
    pub wire_id: SmolStr,
    pub source: NewsSource,
    pub channel: Option<SmolStr>,
    pub published_at_ms: UnixMillis,
    pub delta_ms: i64,
    pub original_text: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DedupCluster {
    pub head_wire_id: SmolStr,
    pub sources: SmallVec<[ClusterSource; 4]>,
    head_ts_ms: i64,
    fingerprint: DedupFingerprint,
}

impl DedupCluster {
    fn refresh_head(&mut self) {
        self.sources.sort_unstable_by(|a, b| {
            a.published_at_ms
                .cmp(&b.published_at_ms)
                .then_with(|| a.wire_id.cmp(&b.wire_id))
        });
        if let Some(head) = self.sources.first() {
            self.head_wire_id = head.wire_id.clone();
            self.head_ts_ms = head.published_at_ms.as_i64();
            let head_ts = self.head_ts_ms;
            for src in &mut self.sources {
                src.delta_ms = src.published_at_ms.as_i64().saturating_sub(head_ts).max(0);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedNewsItem {
    pub wire_id: SmolStr,
    pub raw: NewsItem,
    pub channel_id: Option<u16>,
    pub channel_lower: Option<SmolStr>,
    pub urls: SmallVec<[SmolStr; 2]>,
    pub search_haystack_lower: SmolStr,
    pub fingerprint: DedupFingerprint,
    pub is_breaking: bool,
    pub needs_tr_en: bool,
    pub needs_tr_zh: bool,
    pub local_date: LocalDate,
    pub hms: (u8, u8, u8),
    pub seq: u64,
    cluster_id: u64,
    cached_shape_tag: u64,
    cached_shape_spec: RowShapeSpec,
}

impl IndexedNewsItem {
    pub fn index_item(
        mut raw: NewsItem,
        seq: u64,
        channel_id: Option<u16>,
        zone: UtcOffset,
    ) -> Self {
        let title_clean = raw
            .title
            .take()
            .map(|t| SmolStr::new(t.trim()))
            .filter(|t| !t.is_empty());
        raw.title = title_clean;
        let channel_clean = raw
            .channel
            .take()
            .map(|c| SmolStr::new(c.trim()))
            .filter(|c| !c.is_empty());
        let channel_lower = channel_clean.as_ref().map(|c| {
            if c.is_ascii() {
                SmolStr::new(c.to_ascii_lowercase())
            } else {
                SmolStr::new(c.to_lowercase())
            }
        });
        raw.channel = channel_clean;
        raw.url = raw
            .url
            .take()
            .map(|u| SmolStr::new(u.trim()))
            .filter(|u| !u.is_empty());

        let wire_id = raw.id.clone();
        let urls = extract_all_urls(raw.url.as_deref(), raw.content.as_str());
        let is_breaking =
            detect_breaking_marker(raw.title.as_deref(), raw.content.as_str(), raw.source);
        let fingerprint = compute_fingerprint(raw.title.as_deref(), raw.content.as_str());

        let mut haystack = String::with_capacity(
            raw.title.as_ref().map_or(0, |t| t.len() + 1)
                + raw.content.len()
                + channel_lower.as_ref().map_or(0, |c| c.len() + 1)
                + 16,
        );
        if let Some(title) = &raw.title {
            push_folded_lowercase(&mut haystack, title.as_str());
            haystack.push(' ');
        }
        push_folded_lowercase(&mut haystack, raw.content.as_str());
        if let Some(ch) = &channel_lower {
            haystack.push(' ');
            haystack.push_str(ch.as_str());
        }
        let source_tag = match raw.source {
            NewsSource::Telegram => " telegram",
            NewsSource::FinancialJuice => " financialjuice",
        };
        haystack.push_str(source_tag);

        let (needs_tr_en, needs_tr_zh) =
            text_translation_flags(raw.title.as_deref(), raw.content.as_str());

        let (local_date, h, m, s) = local_date_and_hms(raw.published_at_ms, zone);
        Self {
            wire_id,
            raw,
            channel_id,
            channel_lower,
            urls,
            search_haystack_lower: SmolStr::new(haystack),
            fingerprint,
            is_breaking,
            needs_tr_en,
            needs_tr_zh,
            local_date,
            hms: (h, m, s),
            seq,
            cluster_id: 0,
            cached_shape_tag: 0,
            cached_shape_spec: RowShapeSpec {
                key: RowShapeKey::DayHeader,
                height_px: 0.0,
            },
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum RowSlotKey {
    DayHeader(LocalDate),
    Item(SmolStr),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DisplayRow {
    DayHeader {
        date: LocalDate,
        count: usize,
    },
    Item {
        wire_id: SmolStr,
        cluster_count: usize,
    },
}

impl DisplayRow {
    pub fn slot_key(&self) -> RowSlotKey {
        match self {
            Self::DayHeader { date, .. } => RowSlotKey::DayHeader(*date),
            Self::Item { wire_id, .. } => RowSlotKey::Item(wire_id.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyHeaderState {
    pub date: LocalDate,
    pub push_y: f32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IngestOutcome {
    pub inserted_wire_ids: Vec<SmolStr>,
    pub evicted_wire_ids: Vec<SmolStr>,
    pub total_items: usize,
}

fn compare_items_newest_first(a: &IndexedNewsItem, b: &IndexedNewsItem) -> Ordering {
    b.raw
        .published_at_ms
        .cmp(&a.raw.published_at_ms)
        .then_with(|| b.seq.cmp(&a.seq))
}

fn original_text_of(item: &NewsItem) -> SmolStr {
    match &item.title {
        Some(t) if !t.is_empty() => SmolStr::new(format!("{t}\n{}", item.content)),
        _ => item.content.clone(),
    }
}

pub struct NewsEngine {
    pub items: Vec<IndexedNewsItem>,
    pub id_index: AHashMap<SmolStr, usize>,
    pub channel_registry: ChannelRegistry,
    pub bookmarked_ids: AHashSet<SmolStr>,
    pub paused_staging: VecDeque<IndexedNewsItem>,
    pub paused: bool,
    pub unseen_above_count: usize,
    clusters: AHashMap<u64, DedupCluster>,
    recent_cluster_ids: VecDeque<u64>,
    wire_to_cluster: AHashMap<SmolStr, u64>,
    next_cluster_id: u64,
    pub rows: Vec<DisplayRow>,
    pub row_offsets: Vec<f32>,
    pub row_heights: Vec<f32>,
    pub row_shapes: Vec<RowShapeKey>,
    pub day_headers: Vec<(usize, LocalDate)>,
    pub total_height: f32,
    pub matched_count: usize,
    next_seq: u64,
}

impl Default for NewsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl NewsEngine {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            id_index: AHashMap::new(),
            channel_registry: ChannelRegistry::new(),
            bookmarked_ids: AHashSet::new(),
            paused_staging: VecDeque::new(),
            paused: false,
            unseen_above_count: 0,
            clusters: AHashMap::new(),
            recent_cluster_ids: VecDeque::new(),
            wire_to_cluster: AHashMap::new(),
            next_cluster_id: 1,
            rows: Vec::new(),
            row_offsets: Vec::new(),
            row_heights: Vec::new(),
            row_shapes: Vec::new(),
            day_headers: Vec::new(),
            total_height: 0.0,
            matched_count: 0,
            next_seq: 0,
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.id_index.clear();
        self.channel_registry.clear();
        self.bookmarked_ids.clear();
        self.paused_staging.clear();
        self.paused = false;
        self.unseen_above_count = 0;
        self.clusters.clear();
        self.recent_cluster_ids.clear();
        self.wire_to_cluster.clear();
        self.next_cluster_id = 1;
        self.rows.clear();
        self.row_offsets.clear();
        self.row_heights.clear();
        self.row_shapes.clear();
        self.day_headers.clear();
        self.total_height = 0.0;
        self.matched_count = 0;
        self.next_seq = 0;
    }

    pub fn get_by_id(&self, wire_id: &str) -> Option<&IndexedNewsItem> {
        self.id_index
            .get(wire_id)
            .and_then(|&idx| self.items.get(idx))
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn clear_unseen_above(&mut self) {
        self.unseen_above_count = 0;
    }

    pub fn toggle_bookmark(&mut self, wire_id: &str) -> bool {
        if self.bookmarked_ids.remove(wire_id) {
            false
        } else {
            self.bookmarked_ids.insert(SmolStr::new(wire_id));
            true
        }
    }

    pub fn is_bookmarked(&self, wire_id: &str) -> bool {
        self.bookmarked_ids.contains(wire_id)
    }

    pub fn cluster_for(&self, wire_id: &str) -> Option<&DedupCluster> {
        self.wire_to_cluster
            .get(wire_id)
            .and_then(|cid| self.clusters.get(cid))
    }

    pub fn recluster_dedup(&mut self) -> usize {
        self.clusters.clear();
        self.wire_to_cluster.clear();
        self.recent_cluster_ids.clear();
        self.next_cluster_id = 1;
        for item in &mut self.items {
            item.cluster_id = assign_item_to_cluster(
                &mut self.clusters,
                &mut self.wire_to_cluster,
                &mut self.recent_cluster_ids,
                &mut self.next_cluster_id,
                item,
            );
        }
        self.clusters.len()
    }

    pub fn regroup_timezone(&mut self, zone: UtcOffset) {
        for item in &mut self.items {
            let (local_date, h, m, s) = local_date_and_hms(item.raw.published_at_ms, zone);
            item.local_date = local_date;
            item.hms = (h, m, s);
        }
        for item in &mut self.paused_staging {
            let (local_date, h, m, s) = local_date_and_hms(item.raw.published_at_ms, zone);
            item.local_date = local_date;
            item.hms = (h, m, s);
        }
    }

    pub fn ingest_snapshot(
        &mut self,
        mut raw_items: Vec<NewsItem>,
        zone: UtcOffset,
        rules: &CompiledKeywordRules,
    ) -> IngestOutcome {
        let preserved_bookmarks = std::mem::take(&mut self.bookmarked_ids);
        let preserved_paused = self.paused;
        self.clear();
        self.bookmarked_ids = preserved_bookmarks;
        self.paused = preserved_paused;

        raw_items.sort_by(|a, b| {
            b.published_at_ms
                .cmp(&a.published_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        raw_items.truncate(MAX_SESSION_ITEMS);
        raw_items.reverse();

        self.insert_raw_batch(raw_items, zone, rules)
    }

    pub fn ingest_live(
        &mut self,
        raw_items: Vec<NewsItem>,
        zone: UtcOffset,
        rules: &CompiledKeywordRules,
    ) -> IngestOutcome {
        self.insert_raw_batch(raw_items, zone, rules)
    }

    pub fn stage_paused(
        &mut self,
        raw_items: Vec<NewsItem>,
        zone: UtcOffset,
        _rules: &CompiledKeywordRules,
    ) -> Vec<IndexedNewsItem> {
        let mut staged = Vec::new();
        for raw in raw_items {
            if raw.id.is_empty()
                || self.id_index.contains_key(raw.id.as_str())
                || self
                    .paused_staging
                    .iter()
                    .any(|item| item.wire_id == raw.id)
                || staged
                    .iter()
                    .any(|item: &IndexedNewsItem| item.wire_id == raw.id)
            {
                continue;
            }
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let indexed = IndexedNewsItem::index_item(raw, self.next_seq, None, zone);
            if self.paused_staging.len() >= MAX_PAUSED_STAGING {
                self.paused_staging.pop_front();
            }
            self.paused_staging.push_back(indexed.clone());
            staged.push(indexed);
        }
        staged
    }

    pub fn flush_paused(&mut self, zone: UtcOffset, rules: &CompiledKeywordRules) -> IngestOutcome {
        self.paused = false;
        self.unseen_above_count = 0;
        let pending: Vec<NewsItem> = self
            .paused_staging
            .drain(..)
            .map(|indexed| indexed.raw)
            .collect();
        self.insert_raw_batch(pending, zone, rules)
    }

    pub fn rebuild_projection(
        &mut self,
        config: &NewsConfig,
        search_query: &str,
        view_width_px: f32,
        zone: UtcOffset,
        translations: &NewsTranslationController,
        theme: &Theme,
        anchor: Option<(&str, f32)>,
        locale: Locale,
    ) -> Option<f32> {
        let _ = zone;
        self.rows.clear();
        self.row_offsets.clear();
        self.row_heights.clear();
        self.row_shapes.clear();
        self.day_headers.clear();
        self.total_height = 0.0;
        self.matched_count = 0;

        let rules = CompiledKeywordRules::from_config(config);
        let search_trimmed = search_query.trim();
        let search_lower = if search_trimmed.is_empty() {
            String::new()
        } else {
            fold_lowercase(search_trimmed)
        };
        let selected_filter =
            ChannelIdFilter::compile(&config.selected_channels, &self.channel_registry);
        let blocked_filter =
            ChannelIdFilter::compile(&config.blocked_channels, &self.channel_registry);
        let has_any_tr = translations.cache_len() > 0 || translations.pending_len() > 0;
        let has_multi_clusters = config.dedup_enabled && self.clusters.len() < self.items.len();

        let filter_ctx = FilterMatchCtx {
            config,
            rules: &rules,
            search_lower: search_lower.as_str(),
            selected_filter: &selected_filter,
            blocked_filter: &blocked_filter,
            bookmarked_ids: &self.bookmarked_ids,
            has_any_tr,
            translations,
            locale,
        };

        let mut item_matches = Vec::with_capacity(self.items.len());
        let mut matched_cluster_heads: AHashSet<u64> = AHashSet::new();

        for item in &self.items {
            let matches = filter_ctx.matches(item);
            if matches
                && has_multi_clusters
                && item.cluster_id != 0
                && let Some(cluster) = self.clusters.get(&item.cluster_id)
                && cluster.sources.len() > 1
                && cluster.head_wire_id == item.wire_id
            {
                matched_cluster_heads.insert(item.cluster_id);
            }
            item_matches.push(matches);
        }

        let mut emitted_clusters: AHashSet<u64> = AHashSet::new();
        let mut visible_indices: Vec<(usize, usize)> = Vec::with_capacity(self.items.len());
        for (idx, item) in self.items.iter().enumerate() {
            if !item_matches[idx] {
                continue;
            }
            let cluster_count = if has_multi_clusters
                && item.cluster_id != 0
                && let Some(cluster) = self.clusters.get(&item.cluster_id)
                && cluster.sources.len() > 1
            {
                if matched_cluster_heads.contains(&item.cluster_id)
                    && cluster.head_wire_id != item.wire_id
                {
                    continue;
                }
                if !emitted_clusters.insert(item.cluster_id) {
                    continue;
                }
                cluster.sources.len()
            } else {
                1
            };
            visible_indices.push((idx, cluster_count));
        }

        self.matched_count = visible_indices.len();
        let header_spec = day_header_shape_for_mode(config.view_mode, view_width_px, theme);
        let width_q = (view_width_px.max(1.0).round() as u32).max(1);
        let mode_bits = match config.view_mode {
            NewsViewMode::Feed => 1u64,
            NewsViewMode::Headlines => 2u64,
        };
        let has_watch_rules = !rules.watch_keywords().is_empty();
        let mut cursor_y = 0.0_f32;
        let mut i = 0usize;
        while i < visible_indices.len() {
            let date = self.items[visible_indices[i].0].local_date;
            let mut group_end = i + 1;
            while group_end < visible_indices.len()
                && self.items[visible_indices[group_end].0].local_date == date
            {
                group_end += 1;
            }
            let group_count = group_end - i;
            let hdr_row_idx = self.rows.len();
            self.day_headers.push((hdr_row_idx, date));
            self.rows.push(DisplayRow::DayHeader {
                date,
                count: group_count,
            });
            self.row_offsets.push(cursor_y);
            self.row_heights.push(header_spec.height_px);
            self.row_shapes.push(header_spec.key);
            cursor_y += header_spec.height_px;

            for &(item_idx, cluster_count) in &visible_indices[i..group_end] {
                let item = &mut self.items[item_idx];
                let (tr_opt, has_tr_footer) = if has_any_tr {
                    let tr_ref = if translations.is_showing_original(item.wire_id.as_str()) {
                        None
                    } else {
                        translations.peek_translated(item.wire_id.as_str(), locale)
                    };
                    let tr_footer = matches!(
                        translations.state_for(item.wire_id.as_str(), locale),
                        TranslationEntryState::Ready(_) | TranslationEntryState::Pending
                    );
                    (tr_ref, tr_footer)
                } else {
                    (None, false)
                };
                let has_footer = !item.urls.is_empty()
                    || cluster_count > 1
                    || item.is_breaking
                    || has_tr_footer
                    || (has_watch_rules
                        && !rules
                            .matched_watch_keywords(item.search_haystack_lower.as_str())
                            .is_empty());
                let spec = if let Some(tr) = tr_opt {
                    estimate_row_shape(
                        config.view_mode,
                        view_width_px,
                        tr.title.as_deref().or(item.raw.title.as_deref()),
                        tr.content.as_str(),
                        has_footer,
                        theme,
                    )
                } else {
                    let shape_tag =
                        (u64::from(width_q) << 4) | (mode_bits << 1) | u64::from(has_footer);
                    if item.cached_shape_tag == shape_tag {
                        item.cached_shape_spec
                    } else {
                        let computed = estimate_row_shape(
                            config.view_mode,
                            view_width_px,
                            item.raw.title.as_deref(),
                            item.raw.content.as_str(),
                            has_footer,
                            theme,
                        );
                        item.cached_shape_tag = shape_tag;
                        item.cached_shape_spec = computed;
                        computed
                    }
                };
                self.rows.push(DisplayRow::Item {
                    wire_id: item.wire_id.clone(),
                    cluster_count,
                });
                self.row_offsets.push(cursor_y);
                self.row_heights.push(spec.height_px);
                self.row_shapes.push(spec.key);
                cursor_y += spec.height_px;
            }
            i = group_end;
        }
        self.total_height = cursor_y;

        anchor.and_then(|(anchor_id, prev_offset_y)| {
            self.rows
                .iter()
                .position(
                    |row| matches!(row, DisplayRow::Item { wire_id, .. } if wire_id == anchor_id),
                )
                .map(|row_idx| self.row_offsets[row_idx] - prev_offset_y)
        })
    }

    pub fn update_unseen_above_for_arrivals(
        &mut self,
        inserted_wire_ids: &[SmolStr],
        anchor_wire_id: Option<&str>,
    ) -> usize {
        let Some(anchor_id) = anchor_wire_id else {
            self.unseen_above_count = 0;
            return 0;
        };
        if inserted_wire_ids.is_empty() {
            return 0;
        }
        let Some(anchor_row_idx) = self.rows.iter().position(
            |row| matches!(row, DisplayRow::Item { wire_id, .. } if wire_id == anchor_id),
        ) else {
            return 0;
        };
        let inserted_set: AHashSet<&str> = inserted_wire_ids.iter().map(|s| s.as_str()).collect();
        let mut added = 0usize;
        for row in &self.rows[..anchor_row_idx] {
            if let DisplayRow::Item { wire_id, .. } = row
                && inserted_set.contains(wire_id.as_str())
            {
                added += 1;
            }
        }
        self.unseen_above_count = self.unseen_above_count.saturating_add(added);
        added
    }

    pub fn visible_window(&self, scroll_y: f32, vp_h: f32, overscan: usize) -> Range<usize> {
        if self.rows.is_empty() {
            return 0..0;
        }
        let y0 = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let h = if vp_h.is_finite() { vp_h.max(0.0) } else { 0.0 };
        let y1 = y0 + h;

        let p = self.row_offsets.partition_point(|&off| off <= y0);
        let start_raw = if p > 0 && self.row_offsets[p - 1] + self.row_heights[p - 1] > y0 {
            p - 1
        } else {
            p
        };
        let end_raw = self.row_offsets.partition_point(|&off| off < y1);

        let start = start_raw.saturating_sub(overscan).min(self.rows.len());
        let end = end_raw.saturating_add(overscan).min(self.rows.len());
        start..end.max(start)
    }

    pub fn sticky_day_header_at(&self, scroll_y: f32) -> Option<StickyHeaderState> {
        if self.day_headers.is_empty() || self.rows.is_empty() {
            return None;
        }
        let y = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let pos = self
            .day_headers
            .partition_point(|&(row_idx, _)| self.row_offsets[row_idx] <= y);
        let active_idx = pos.saturating_sub(1);
        let (cur_row_idx, cur_date) = self.day_headers[active_idx];
        let raw_cur_h = self.row_heights[cur_row_idx];
        let cur_h = if raw_cur_h.is_finite() {
            raw_cur_h.max(0.0)
        } else {
            0.0
        };
        let push_y = if let Some(&(next_row_idx, _)) = self.day_headers.get(active_idx + 1) {
            let next_y = self.row_offsets[next_row_idx];
            let gap = next_y - y;
            if gap < cur_h {
                clamp_f32(gap - cur_h, -cur_h, 0.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        Some(StickyHeaderState {
            date: cur_date,
            push_y,
        })
    }

    pub fn dehydrate_warm(
        &self,
        account_id: SmolStr,
        selected_wire_id: Option<SmolStr>,
        scroll_y: f32,
        search_query: SmolStr,
    ) -> NewsWarm {
        let mut bookmarked_ids: Vec<SmolStr> = self.bookmarked_ids.iter().cloned().collect();
        bookmarked_ids.sort_unstable();
        let mut warm = NewsWarm {
            account_id,
            items: self
                .items
                .iter()
                .take(WARM_MAX_ITEMS)
                .map(|indexed| indexed.raw.clone())
                .collect(),
            bookmarked_ids,
            selected_wire_id,
            scroll_y,
            paused: self.paused,
            search_query,
        };
        warm.normalize();
        warm
    }

    pub fn hydrate_warm(
        &mut self,
        warm: &NewsWarm,
        current_account_id: Option<&str>,
        zone: UtcOffset,
        rules: &CompiledKeywordRules,
    ) -> bool {
        if warm.account_id.is_empty() || current_account_id != Some(warm.account_id.as_str()) {
            return false;
        }
        self.clear();
        for id in &warm.bookmarked_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                self.bookmarked_ids.insert(SmolStr::new(trimmed));
            }
        }
        let items: Vec<NewsItem> = warm.items.iter().take(WARM_MAX_ITEMS).cloned().collect();
        let _ = self.ingest_snapshot(items, zone, rules);
        self.paused = warm.paused;
        true
    }

    fn insert_raw_batch(
        &mut self,
        mut raw_items: Vec<NewsItem>,
        zone: UtcOffset,
        _rules: &CompiledKeywordRules,
    ) -> IngestOutcome {
        let oldest_ts = (self.items.len() >= MAX_SESSION_ITEMS)
            .then(|| self.items.last().map(|oldest| oldest.raw.published_at_ms))
            .flatten();

        if raw_items.len() == 1 {
            let raw = raw_items.pop().expect("single item");
            if raw.id.is_empty()
                || self.id_index.contains_key(raw.id.as_str())
                || oldest_ts.is_some_and(|oldest| raw.published_at_ms < oldest)
            {
                return IngestOutcome {
                    inserted_wire_ids: Vec::new(),
                    evicted_wire_ids: Vec::new(),
                    total_items: self.items.len(),
                };
            }
            let channel_id = raw
                .channel
                .as_deref()
                .and_then(|ch| self.channel_registry.register(ch));
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let mut indexed = IndexedNewsItem::index_item(raw, self.next_seq, channel_id, zone);
            indexed.cluster_id = self.assign_to_cluster(&indexed);
            let wire_id = indexed.wire_id.clone();

            let is_newest_front = self
                .items
                .first()
                .is_none_or(|head| compare_items_newest_first(&indexed, head).is_lt());
            if is_newest_front {
                let mut evicted_wire_ids = Vec::new();
                if self.items.len() >= MAX_SESSION_ITEMS
                    && let Some(evicted) = self.items.pop()
                {
                    if let Some(cid) = evicted.channel_id {
                        self.channel_registry.decrement(cid);
                    }
                    self.retire_from_cluster(&evicted.wire_id);
                    self.id_index.remove(evicted.wire_id.as_str());
                    evicted_wire_ids.push(evicted.wire_id);
                }
                self.items.insert(0, indexed);
                for idx in self.id_index.values_mut() {
                    *idx += 1;
                }
                self.id_index.insert(wire_id.clone(), 0);
                return IngestOutcome {
                    inserted_wire_ids: vec![wire_id],
                    evicted_wire_ids,
                    total_items: self.items.len(),
                };
            }

            let mut inserted_wire_ids = vec![wire_id];
            let mut evicted_wire_ids = Vec::new();
            self.items.push(indexed);
            self.items.sort_by(compare_items_newest_first);
            while self.items.len() > MAX_SESSION_ITEMS {
                if let Some(evicted) = self.items.pop() {
                    if let Some(cid) = evicted.channel_id {
                        self.channel_registry.decrement(cid);
                    }
                    self.retire_from_cluster(&evicted.wire_id);
                    evicted_wire_ids.push(evicted.wire_id);
                }
            }
            self.rebuild_id_index();
            if !evicted_wire_ids.is_empty() {
                inserted_wire_ids.retain(|id| !evicted_wire_ids.iter().any(|ev| ev == id));
            }
            return IngestOutcome {
                inserted_wire_ids,
                evicted_wire_ids,
                total_items: self.items.len(),
            };
        }

        let mut inserted_wire_ids = Vec::new();
        let mut evicted_wire_ids = Vec::new();
        let mut seen_in_batch: AHashSet<SmolStr> = AHashSet::with_capacity(raw_items.len());

        for raw in raw_items {
            if raw.id.is_empty()
                || self.id_index.contains_key(raw.id.as_str())
                || !seen_in_batch.insert(raw.id.clone())
            {
                continue;
            }
            if oldest_ts.is_some_and(|oldest| raw.published_at_ms < oldest) {
                continue;
            }
            let channel_id = raw
                .channel
                .as_deref()
                .and_then(|ch| self.channel_registry.register(ch));
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let mut indexed = IndexedNewsItem::index_item(raw, self.next_seq, channel_id, zone);
            indexed.cluster_id = self.assign_to_cluster(&indexed);
            inserted_wire_ids.push(indexed.wire_id.clone());
            self.items.push(indexed);
        }

        if !inserted_wire_ids.is_empty() {
            self.items.sort_by(compare_items_newest_first);
            while self.items.len() > MAX_SESSION_ITEMS {
                if let Some(evicted) = self.items.pop() {
                    if let Some(cid) = evicted.channel_id {
                        self.channel_registry.decrement(cid);
                    }
                    self.retire_from_cluster(&evicted.wire_id);
                    evicted_wire_ids.push(evicted.wire_id);
                }
            }
            self.rebuild_id_index();
            if !evicted_wire_ids.is_empty() {
                let evicted_set: AHashSet<&str> =
                    evicted_wire_ids.iter().map(|s| s.as_str()).collect();
                inserted_wire_ids.retain(|id| !evicted_set.contains(id.as_str()));
            }
        }

        IngestOutcome {
            inserted_wire_ids,
            evicted_wire_ids,
            total_items: self.items.len(),
        }
    }

    fn rebuild_id_index(&mut self) {
        self.id_index.clear();
        let cap = self.id_index.capacity();
        if cap < self.items.len() {
            self.id_index.reserve(self.items.len() - cap);
        }
        for (idx, item) in self.items.iter().enumerate() {
            self.id_index.insert(item.wire_id.clone(), idx);
        }
    }

    fn assign_to_cluster(&mut self, item: &IndexedNewsItem) -> u64 {
        assign_item_to_cluster(
            &mut self.clusters,
            &mut self.wire_to_cluster,
            &mut self.recent_cluster_ids,
            &mut self.next_cluster_id,
            item,
        )
    }

    fn retire_from_cluster(&mut self, wire_id: &str) {
        let Some(cid) = self.wire_to_cluster.remove(wire_id) else {
            return;
        };
        let mut remove_cluster = false;
        let mut new_head_id = None;
        if let Some(cluster) = self.clusters.get_mut(&cid) {
            cluster.sources.retain(|s| s.wire_id != wire_id);
            if cluster.sources.is_empty() {
                remove_cluster = true;
            } else if cluster.head_wire_id == wire_id {
                cluster.refresh_head();
                new_head_id = Some(cluster.head_wire_id.clone());
            }
        }
        if remove_cluster {
            self.clusters.remove(&cid);
        } else if let Some(head_id) = new_head_id {
            let head_fp = self
                .items
                .iter()
                .find(|it| it.wire_id == head_id)
                .map(|it| it.fingerprint);
            if let Some(fp) = head_fp
                && let Some(cluster) = self.clusters.get_mut(&cid)
            {
                cluster.fingerprint = fp;
            }
        }
    }
}

struct ChannelIdFilter<'a> {
    active: bool,
    mask: [u64; 4],
    overflow_ids: SmallVec<[u16; 8]>,
    fallback_names: &'a [SmolStr],
    has_unregistered: bool,
}

impl<'a> ChannelIdFilter<'a> {
    fn compile(names: &'a [SmolStr], registry: &ChannelRegistry) -> Self {
        if names.is_empty() {
            return Self {
                active: false,
                mask: [0; 4],
                overflow_ids: SmallVec::new(),
                fallback_names: names,
                has_unregistered: false,
            };
        }
        let mut mask = [0u64; 4];
        let mut overflow_ids = SmallVec::new();
        let mut has_unregistered = false;
        for name in names {
            if let Some(id) = registry.id_for(name.as_str()) {
                let idx = usize::from(id);
                if idx < 256 {
                    mask[idx >> 6] |= 1u64 << (idx & 63);
                } else {
                    overflow_ids.push(id);
                }
            } else {
                has_unregistered = true;
            }
        }
        Self {
            active: true,
            mask,
            overflow_ids,
            fallback_names: names,
            has_unregistered,
        }
    }

    fn matches(&self, item: &IndexedNewsItem) -> bool {
        let Some(cid) = item.channel_id else {
            return false;
        };
        let idx = usize::from(cid);
        if idx < 256 {
            if (self.mask[idx >> 6] & (1u64 << (idx & 63))) != 0 {
                return true;
            }
        } else if self.overflow_ids.contains(&cid) {
            return true;
        }
        if self.has_unregistered
            && let Some(ch) = item.channel_lower.as_deref()
        {
            return self.fallback_names.iter().any(|n| n.as_str() == ch);
        }
        false
    }
}

struct FilterMatchCtx<'a> {
    config: &'a NewsConfig,
    rules: &'a CompiledKeywordRules,
    search_lower: &'a str,
    selected_filter: &'a ChannelIdFilter<'a>,
    blocked_filter: &'a ChannelIdFilter<'a>,
    bookmarked_ids: &'a AHashSet<SmolStr>,
    has_any_tr: bool,
    translations: &'a NewsTranslationController,
    locale: Locale,
}

impl FilterMatchCtx<'_> {
    fn matches(&self, item: &IndexedNewsItem) -> bool {
        if !self.config.categories.contains(item.raw.kind) {
            return false;
        }
        if !self.config.sources.contains(item.raw.source) {
            return false;
        }
        if self.selected_filter.active && !self.selected_filter.matches(item) {
            return false;
        }
        if self.blocked_filter.active && self.blocked_filter.matches(item) {
            return false;
        }
        if self.rules.is_excluded(item.search_haystack_lower.as_str()) {
            return false;
        }
        if self.config.only_bookmarked && !self.bookmarked_ids.contains(item.wire_id.as_str()) {
            return false;
        }
        if self.config.only_priority
            && !(self.config.alerts.breaking_enabled && item.is_breaking)
            && self
                .rules
                .matched_watch_keywords(item.search_haystack_lower.as_str())
                .is_empty()
        {
            return false;
        }
        if !self.search_lower.is_empty() {
            let in_orig = item.search_haystack_lower.contains(self.search_lower);
            let in_tr = !in_orig
                && self.has_any_tr
                && self
                    .translations
                    .peek_translated(item.wire_id.as_str(), self.locale)
                    .is_some_and(|tr| {
                        fold_lowercase(tr.content.as_str()).contains(self.search_lower)
                            || tr
                                .title
                                .as_deref()
                                .is_some_and(|t| fold_lowercase(t).contains(self.search_lower))
                    });
            if !in_orig && !in_tr {
                return false;
            }
        }
        true
    }
}

fn assign_item_to_cluster(
    clusters: &mut AHashMap<u64, DedupCluster>,
    wire_to_cluster: &mut AHashMap<SmolStr, u64>,
    recent_cluster_ids: &mut VecDeque<u64>,
    next_cluster_id: &mut u64,
    item: &IndexedNewsItem,
) -> u64 {
    let item_ts = item.raw.published_at_ms.as_i64();
    let mut matched_cid = None;
    for &cid in recent_cluster_ids.iter().rev().take(DEDUP_SCAN_CLUSTERS) {
        if let Some(cluster) = clusters.get(&cid)
            && (cluster.head_ts_ms - item_ts).abs() <= DEDUP_WINDOW_MS
            && fingerprints_match(&cluster.fingerprint, &item.fingerprint)
        {
            matched_cid = Some(cid);
            break;
        }
    }

    let src = ClusterSource {
        wire_id: item.wire_id.clone(),
        source: item.raw.source,
        channel: item.raw.channel.clone(),
        published_at_ms: item.raw.published_at_ms,
        delta_ms: 0,
        original_text: original_text_of(&item.raw),
    };

    if let Some(cid) = matched_cid {
        if let Some(cluster) = clusters.get_mut(&cid) {
            let was_earlier = item_ts < cluster.head_ts_ms;
            cluster.sources.push(src);
            cluster.refresh_head();
            if was_earlier && cluster.head_wire_id == item.wire_id {
                cluster.fingerprint = item.fingerprint;
            }
        }
        wire_to_cluster.insert(item.wire_id.clone(), cid);
        return cid;
    }

    let cid = *next_cluster_id;
    *next_cluster_id = next_cluster_id.wrapping_add(1).max(1);
    let mut sources = SmallVec::new();
    sources.push(src);
    let cluster = DedupCluster {
        head_wire_id: item.wire_id.clone(),
        sources,
        head_ts_ms: item_ts,
        fingerprint: item.fingerprint,
    };
    clusters.insert(cid, cluster);
    wire_to_cluster.insert(item.wire_id.clone(), cid);
    recent_cluster_ids.push_back(cid);
    if recent_cluster_ids.len() > MAX_SESSION_ITEMS * 2 {
        recent_cluster_ids.retain(|id| clusters.contains_key(id));
    }
    cid
}
