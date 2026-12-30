use std::{cmp::Ordering, collections::VecDeque, ops::Range};

use ahash::{AHashMap, AHashSet};
use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::domains::NewsItem;
use smallvec::SmallVec;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    math::clamp_f32,
    theme::{TextRole, Theme},
};

use crate::{
    clock::{LocalDate, local_date_and_hms},
    config::{NewsConfig, NewsViewMode, NewsWarm, WARM_MAX_ITEMS},
    text::{
        DedupFingerprint, ExactRowMetrics, RowShapeKey, compute_fingerprint, day_header_metrics,
        estimate_row_shape_with_metrics, fingerprints_match, fold_lowercase, headlines_row_metrics,
        push_folded_lowercase, text_translation_flags,
    },
    translation::NewsTranslationController,
};

pub const MAX_SESSION_ITEMS: usize = 1_000;
pub const MAX_EXACT_HEIGHT_CACHE: usize = 4_096;
pub const DEDUP_WINDOW_MS: i64 = 600_000;
pub const DEDUP_SCAN_CLUSTERS: usize = 64;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ExactHeightKey {
    pub wire_id: SmolStr,
    pub width_px: u16,
    pub tr_rev: u64,
    pub locale_hash: u64,
}

pub fn quantize_width_px(feed_w: f32) -> u16 {
    if !(feed_w.is_finite() && feed_w > 0.0) {
        return 1;
    }
    clamp_f32(feed_w.round(), 1.0, f32::from(u16::MAX)) as u16
}

pub const fn locale_hash(locale: Locale) -> u64 {
    locale as u8 as u64
}

pub fn exact_height_key(
    wire_id: SmolStr,
    feed_w: f32,
    tr_rev: u64,
    locale: Locale,
) -> ExactHeightKey {
    ExactHeightKey {
        wire_id,
        width_px: quantize_width_px(feed_w),
        tr_rev,
        locale_hash: locale_hash(locale),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ClusterMember {
    wire_id: SmolStr,
    published_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DedupCluster {
    head_wire_id: SmolStr,
    members: SmallVec<[ClusterMember; 4]>,
    head_ts_ms: i64,
    fingerprint: DedupFingerprint,
}

impl DedupCluster {
    fn refresh_head(&mut self) {
        self.members.sort_unstable_by(|a, b| {
            a.published_at_ms
                .cmp(&b.published_at_ms)
                .then_with(|| a.wire_id.cmp(&b.wire_id))
        });
        if let Some(head) = self.members.first() {
            self.head_wire_id = head.wire_id.clone();
            self.head_ts_ms = head.published_at_ms.as_i64();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CachedEstShape {
    width_px: u16,
    badge_w_bits: u32,
    title_fs_bits: u32,
    title_lh_bits: u32,
    body_fs_bits: u32,
    body_lh_bits: u32,
    tr_rev: u64,
    locale_hash: u64,
    metrics: ExactRowMetrics,
}

impl CachedEstShape {
    #[inline(always)]
    const fn matches(
        self,
        width_px: u16,
        badge_w_bits: u32,
        title_fs_bits: u32,
        title_lh_bits: u32,
        body_fs_bits: u32,
        body_lh_bits: u32,
        tr_rev: u64,
        locale_hash: u64,
    ) -> bool {
        self.width_px == width_px
            && self.badge_w_bits == badge_w_bits
            && self.title_fs_bits == title_fs_bits
            && self.title_lh_bits == title_lh_bits
            && self.body_fs_bits == body_fs_bits
            && self.body_lh_bits == body_lh_bits
            && self.tr_rev == tr_rev
            && self.locale_hash == locale_hash
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedNewsItem {
    pub wire_id: SmolStr,
    pub raw: NewsItem,
    pub search_haystack_lower: SmolStr,
    pub fingerprint: DedupFingerprint,
    pub needs_tr_en: bool,
    pub needs_tr_zh: bool,
    pub local_date: LocalDate,
    pub hms: (u8, u8, u8),
    pub seq: u64,
    cluster_id: u64,
    pub cached_exact: Option<(u16, u64, u64, ExactRowMetrics)>,
    cached_est: Option<CachedEstShape>,
}

impl IndexedNewsItem {
    pub fn index_item(mut raw: NewsItem, seq: u64, zone: UtcOffset) -> Self {
        let title_clean = raw
            .title
            .take()
            .map(|t| SmolStr::new(t.trim()))
            .filter(|t| !t.is_empty());
        raw.title = title_clean;
        raw.channel = raw
            .channel
            .take()
            .map(|c| SmolStr::new(c.trim()))
            .filter(|c| !c.is_empty());
        raw.url = raw
            .url
            .take()
            .map(|u| SmolStr::new(u.trim()))
            .filter(|u| !u.is_empty());

        let wire_id = raw.id.clone();
        let fingerprint = compute_fingerprint(raw.title.as_deref(), raw.content.as_str());

        let mut haystack = String::with_capacity(
            raw.title.as_ref().map_or(0, |t| t.len() + 1) + raw.content.len(),
        );
        if let Some(title) = &raw.title {
            push_folded_lowercase(&mut haystack, title.as_str());
            haystack.push(' ');
        }
        push_folded_lowercase(&mut haystack, raw.content.as_str());

        let (needs_tr_en, needs_tr_zh) =
            text_translation_flags(raw.title.as_deref(), raw.content.as_str());

        let (local_date, h, m, s) = local_date_and_hms(raw.published_at_ms, zone);
        Self {
            wire_id,
            raw,
            search_haystack_lower: SmolStr::new(haystack),
            fingerprint,
            needs_tr_en,
            needs_tr_zh,
            local_date,
            hms: (h, m, s),
            seq,
            cluster_id: 0,
            cached_exact: None,
            cached_est: None,
        }
    }
}

const ROW_KEY_ITEM_FLAG: u64 = 1u64 << 63;

#[inline(always)]
pub const fn day_header_row_key(date: LocalDate) -> u64 {
    (((date.0 as u32) as u64) << 16) | ((date.1 as u64) << 8) | (date.2 as u64)
}

#[inline(always)]
pub const fn item_row_key(seq: u64) -> u64 {
    ROW_KEY_ITEM_FLAG | (seq & !ROW_KEY_ITEM_FLAG)
}

#[inline(always)]
pub const fn is_item_row_key(key: u64) -> bool {
    (key & ROW_KEY_ITEM_FLAG) != 0
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum RowSlotKey {
    DayHeader(LocalDate),
    Item(SmolStr),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DisplayRow {
    DayHeader { date: LocalDate, count: usize },
    Item { wire_id: SmolStr },
}

impl DisplayRow {
    pub fn slot_key(&self) -> RowSlotKey {
        match self {
            Self::DayHeader { date, .. } => RowSlotKey::DayHeader(*date),
            Self::Item { wire_id } => RowSlotKey::Item(wire_id.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyHeaderState {
    pub date: LocalDate,
    pub count: usize,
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

pub struct NewsEngine {
    pub items: VecDeque<IndexedNewsItem>,
    pub id_index: AHashMap<SmolStr, i64>,
    head_offset: i64,
    pub unseen_above_count: usize,
    clusters: AHashMap<u64, DedupCluster>,
    recent_cluster_ids: VecDeque<u64>,
    wire_to_cluster: AHashMap<SmolStr, u64>,
    next_cluster_id: u64,
    pub rows: Vec<DisplayRow>,
    pub row_keys: Vec<u64>,
    rows_rev: u64,
    pub row_offsets: Vec<f32>,
    pub row_heights: Vec<f32>,
    pub row_shapes: Vec<RowShapeKey>,
    pub day_headers: Vec<(usize, LocalDate)>,
    pub exact_heights: AHashMap<ExactHeightKey, ExactRowMetrics>,
    cached_exact_widths: AHashSet<u16>,
    pub total_height: f32,
    pub matched_count: usize,
    next_seq: u64,
    scratch_matches: Vec<bool>,
    scratch_visible: Vec<usize>,
    scratch_matched_cluster_heads: AHashSet<u64>,
    scratch_emitted_clusters: AHashSet<u64>,
}

impl Default for NewsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl NewsEngine {
    pub fn new() -> Self {
        Self {
            items: VecDeque::new(),
            id_index: AHashMap::new(),
            head_offset: 0,
            unseen_above_count: 0,
            clusters: AHashMap::new(),
            recent_cluster_ids: VecDeque::new(),
            wire_to_cluster: AHashMap::new(),
            next_cluster_id: 1,
            rows: Vec::new(),
            row_keys: Vec::new(),
            rows_rev: 0,
            row_offsets: Vec::new(),
            row_heights: Vec::new(),
            row_shapes: Vec::new(),
            day_headers: Vec::new(),
            exact_heights: AHashMap::new(),
            cached_exact_widths: AHashSet::new(),
            total_height: 0.0,
            matched_count: 0,
            next_seq: 0,
            scratch_matches: Vec::new(),
            scratch_visible: Vec::new(),
            scratch_matched_cluster_heads: AHashSet::new(),
            scratch_emitted_clusters: AHashSet::new(),
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.id_index.clear();
        self.head_offset = 0;
        self.unseen_above_count = 0;
        self.clusters.clear();
        self.recent_cluster_ids.clear();
        self.wire_to_cluster.clear();
        self.next_cluster_id = 1;
        self.rows.clear();
        self.row_keys.clear();
        self.rows_rev = self.rows_rev.wrapping_add(1);
        self.row_offsets.clear();
        self.row_heights.clear();
        self.row_shapes.clear();
        self.day_headers.clear();
        self.exact_heights.clear();
        self.cached_exact_widths.clear();
        self.total_height = 0.0;
        self.matched_count = 0;
        self.next_seq = 0;
        self.scratch_matches.clear();
        self.scratch_visible.clear();
        self.scratch_matched_cluster_heads.clear();
        self.scratch_emitted_clusters.clear();
    }

    pub fn row_key_for_wire_id(&self, wire_id: &str) -> Option<u64> {
        self.get_by_id(wire_id).map(|it| item_row_key(it.seq))
    }

    #[inline(always)]
    pub const fn rows_rev(&self) -> u64 {
        self.rows_rev
    }

    #[inline(always)]
    pub fn index_of(&self, wire_id: &str) -> Option<usize> {
        let &slot = self.id_index.get(wire_id)?;
        usize::try_from(slot - self.head_offset).ok()
    }

    pub fn get_by_id(&self, wire_id: &str) -> Option<&IndexedNewsItem> {
        self.index_of(wire_id).and_then(|idx| self.items.get(idx))
    }

    pub fn clear_unseen_above(&mut self) {
        self.unseen_above_count = 0;
    }

    pub fn cluster_head_for(&self, wire_id: &str) -> Option<&str> {
        self.wire_to_cluster
            .get(wire_id)
            .and_then(|cid| self.clusters.get(cid))
            .map(|cluster| cluster.head_wire_id.as_str())
    }

    pub fn cluster_len_for(&self, wire_id: &str) -> usize {
        self.wire_to_cluster
            .get(wire_id)
            .and_then(|cid| self.clusters.get(cid))
            .map_or(0, |cluster| cluster.members.len())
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
    }

    pub fn ingest_snapshot(
        &mut self,
        mut raw_items: Vec<NewsItem>,
        zone: UtcOffset,
    ) -> IngestOutcome {
        self.clear();

        raw_items.sort_unstable_by(|a, b| {
            b.published_at_ms
                .cmp(&a.published_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut deduped: Vec<NewsItem> = Vec::with_capacity(raw_items.len().min(MAX_SESSION_ITEMS));
        let mut seen: AHashSet<SmolStr> =
            AHashSet::with_capacity(raw_items.len().min(MAX_SESSION_ITEMS));
        for raw in raw_items {
            if raw.id.is_empty() || !seen.insert(raw.id.clone()) {
                continue;
            }
            deduped.push(raw);
            if deduped.len() >= MAX_SESSION_ITEMS {
                break;
            }
        }

        let count = deduped.len();
        self.items.reserve(count);
        self.id_index.reserve(count);
        let mut inserted_wire_ids = Vec::with_capacity(count);

        for raw in deduped.into_iter().rev() {
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let mut indexed = IndexedNewsItem::index_item(raw, self.next_seq, zone);
            indexed.cluster_id = self.assign_to_cluster(&indexed);
            let wire_id = indexed.wire_id.clone();
            self.items.push_front(indexed);
            self.head_offset -= 1;
            self.id_index.insert(wire_id.clone(), self.head_offset);
            inserted_wire_ids.push(wire_id);
        }

        IngestOutcome {
            inserted_wire_ids,
            evicted_wire_ids: Vec::new(),
            total_items: self.items.len(),
        }
    }

    pub fn ingest_live(&mut self, raw_items: Vec<NewsItem>, zone: UtcOffset) -> IngestOutcome {
        self.insert_raw_batch(raw_items, zone)
    }

    pub fn cache_exact_height(&mut self, key: ExactHeightKey, metrics: ExactRowMetrics) {
        if !(metrics.total_h.is_finite() && metrics.total_h > 0.0) {
            return;
        }
        if let Some(idx) = self.index_of(key.wire_id.as_str())
            && let Some(item) = self.items.get_mut(idx)
        {
            item.cached_exact = Some((key.width_px, key.tr_rev, key.locale_hash, metrics));
        }
        if self.exact_heights.len() >= MAX_EXACT_HEIGHT_CACHE
            && !self.exact_heights.contains_key(&key)
        {
            self.exact_heights
                .retain(|k, _| self.id_index.contains_key(k.wire_id.as_str()));
            if self.exact_heights.len() >= MAX_EXACT_HEIGHT_CACHE {
                let keep_w = key.width_px;
                self.exact_heights.retain(|k, _| k.width_px == keep_w);
                self.cached_exact_widths.clear();
                if !self.exact_heights.is_empty() {
                    self.cached_exact_widths.insert(keep_w);
                }
                if self.exact_heights.len() >= MAX_EXACT_HEIGHT_CACHE {
                    self.exact_heights.clear();
                    self.cached_exact_widths.clear();
                }
            }
        }
        self.cached_exact_widths.insert(key.width_px);
        self.exact_heights.insert(key, metrics);
    }

    pub fn lookup_exact_height_quantized(
        &self,
        item: &IndexedNewsItem,
        width_px: u16,
        tr_rev: u64,
        loc_hash: u64,
    ) -> Option<ExactRowMetrics> {
        if let Some((w, rev, lh, metrics)) = item.cached_exact
            && w == width_px
            && rev == tr_rev
            && lh == loc_hash
        {
            return Some(metrics);
        }
        if self.cached_exact_widths.contains(&width_px) {
            let key = ExactHeightKey {
                wire_id: item.wire_id.clone(),
                width_px,
                tr_rev,
                locale_hash: loc_hash,
            };
            return self.exact_heights.get(&key).copied();
        }
        None
    }

    pub fn lookup_exact_height(
        &self,
        item: &IndexedNewsItem,
        feed_w: f32,
        tr_rev: u64,
        locale: Locale,
    ) -> Option<ExactRowMetrics> {
        self.lookup_exact_height_quantized(
            item,
            quantize_width_px(feed_w),
            tr_rev,
            locale_hash(locale),
        )
    }

    pub fn clear_exact_heights(&mut self) {
        self.exact_heights.clear();
        self.cached_exact_widths.clear();
        for item in &mut self.items {
            item.cached_exact = None;
            item.cached_est = None;
        }
    }

    pub fn rebuild_projection(
        &mut self,
        config: &NewsConfig,
        search_query: &str,
        feed_w: f32,
        badge_width_px: f32,
        translations: &NewsTranslationController,
        theme: &Theme,
        anchor: Option<(&str, f32)>,
        locale: Locale,
    ) -> Option<f32> {
        self.rows.clear();
        self.row_keys.clear();
        self.rows_rev = self.rows_rev.wrapping_add(1);
        self.row_offsets.clear();
        self.row_heights.clear();
        self.row_shapes.clear();
        self.day_headers.clear();
        self.total_height = 0.0;
        self.matched_count = 0;
        self.scratch_matches.clear();
        self.scratch_visible.clear();

        let search_trimmed = search_query.trim();
        let search_lower = if search_trimmed.is_empty() {
            String::new()
        } else {
            fold_lowercase(search_trimmed)
        };
        let has_any_tr = translations.cache_len() > 0 || translations.pending_len() > 0;
        let has_multi_clusters = self.clusters.len() < self.items.len();

        let filter_ctx = FilterMatchCtx {
            config,
            search_lower: search_lower.as_str(),
            has_any_tr,
            translations,
            locale,
        };

        self.scratch_matched_cluster_heads.clear();
        self.scratch_matches.reserve(self.items.len());

        for item in &self.items {
            let matches = filter_ctx.matches(item);
            if matches
                && has_multi_clusters
                && item.cluster_id != 0
                && let Some(cluster) = self.clusters.get(&item.cluster_id)
                && cluster.members.len() > 1
                && cluster.head_wire_id == item.wire_id
            {
                self.scratch_matched_cluster_heads.insert(item.cluster_id);
            }
            self.scratch_matches.push(matches);
        }

        self.scratch_emitted_clusters.clear();
        self.scratch_visible.reserve(self.items.len());
        for (idx, item) in self.items.iter().enumerate() {
            if !self.scratch_matches[idx] {
                continue;
            }
            if has_multi_clusters
                && item.cluster_id != 0
                && let Some(cluster) = self.clusters.get(&item.cluster_id)
                && cluster.members.len() > 1
            {
                if self
                    .scratch_matched_cluster_heads
                    .contains(&item.cluster_id)
                    && cluster.head_wire_id != item.wire_id
                {
                    continue;
                }
                if !self.scratch_emitted_clusters.insert(item.cluster_id) {
                    continue;
                }
            }
            self.scratch_visible.push(idx);
        }

        self.matched_count = self.scratch_visible.len();
        let header_metrics = day_header_metrics();
        let width_px = quantize_width_px(feed_w);
        let loc_hash = locale_hash(locale);
        let title_ts = theme.text_style(TextRole::PanelTitle, theme.palette.text_primary);
        let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
        let (title_fs, title_lh) = (title_ts.font_size.0, title_ts.line_height);
        let (body_fs, body_lh) = (body_ts.font_size.0, body_ts.line_height);
        let badge_w_bits = badge_width_px.to_bits();
        let title_fs_bits = title_fs.to_bits();
        let title_lh_bits = title_lh.to_bits();
        let body_fs_bits = body_fs.to_bits();
        let body_lh_bits = body_lh.to_bits();
        let has_exact_for_width = self.cached_exact_widths.contains(&width_px);

        let mut cursor_y = 0.0_f32;
        let mut i = 0usize;
        while i < self.scratch_visible.len() {
            let date = self.items[self.scratch_visible[i]].local_date;
            let mut group_end = i + 1;
            while group_end < self.scratch_visible.len()
                && self.items[self.scratch_visible[group_end]].local_date == date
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
            self.row_keys.push(day_header_row_key(date));
            self.row_offsets.push(cursor_y);
            self.row_heights.push(header_metrics.total_h);
            self.row_shapes.push(header_metrics.shape);
            cursor_y += header_metrics.total_h;

            for pos in i..group_end {
                let item_idx = self.scratch_visible[pos];
                let item = &mut self.items[item_idx];
                let metrics = match config.view_mode {
                    NewsViewMode::Headlines => headlines_row_metrics(),
                    NewsViewMode::Feed => {
                        let tr_opt = if has_any_tr
                            && !translations.is_showing_original(item.wire_id.as_str())
                        {
                            translations.peek_translated(item.wire_id.as_str(), locale)
                        } else {
                            None
                        };
                        let tr_rev = u64::from(tr_opt.is_some());
                        if let Some((w, rev, lh, cached)) = item.cached_exact
                            && w == width_px
                            && rev == tr_rev
                            && lh == loc_hash
                        {
                            cached
                        } else if has_exact_for_width
                            && let Some(&cached) = self.exact_heights.get(&ExactHeightKey {
                                wire_id: item.wire_id.clone(),
                                width_px,
                                tr_rev,
                                locale_hash: loc_hash,
                            })
                        {
                            item.cached_exact = Some((width_px, tr_rev, loc_hash, cached));
                            cached
                        } else if let Some(est) = item.cached_est
                            && est.matches(
                                width_px,
                                badge_w_bits,
                                title_fs_bits,
                                title_lh_bits,
                                body_fs_bits,
                                body_lh_bits,
                                tr_rev,
                                loc_hash,
                            )
                        {
                            est.metrics
                        } else {
                            let (title_slice, content_slice) = match tr_opt {
                                Some(tr) => (
                                    tr.title.as_deref().or(item.raw.title.as_deref()),
                                    tr.content.as_str(),
                                ),
                                None => (item.raw.title.as_deref(), item.raw.content.as_str()),
                            };
                            let computed = estimate_row_shape_with_metrics(
                                NewsViewMode::Feed,
                                feed_w,
                                badge_width_px,
                                title_slice,
                                content_slice,
                                title_fs,
                                title_lh,
                                body_fs,
                                body_lh,
                            );
                            item.cached_est = Some(CachedEstShape {
                                width_px,
                                badge_w_bits,
                                title_fs_bits,
                                title_lh_bits,
                                body_fs_bits,
                                body_lh_bits,
                                tr_rev,
                                locale_hash: loc_hash,
                                metrics: computed,
                            });
                            computed
                        }
                    }
                };
                let seq = item.seq;
                self.rows.push(DisplayRow::Item {
                    wire_id: item.wire_id.clone(),
                });
                self.row_keys.push(item_row_key(seq));
                self.row_offsets.push(cursor_y);
                self.row_heights.push(metrics.total_h);
                self.row_shapes.push(metrics.shape);
                cursor_y += metrics.total_h;
            }
            i = group_end;
        }
        self.total_height = cursor_y;

        anchor.and_then(|(anchor_id, prev_offset_y)| {
            self.rows
                .iter()
                .position(|row| matches!(row, DisplayRow::Item { wire_id } if wire_id == anchor_id))
                .map(|row_idx| self.row_offsets[row_idx] - prev_offset_y)
        })
    }

    pub fn update_rows_for_translations(
        &mut self,
        wire_ids: &[SmolStr],
        feed_w: f32,
        badge_width_px: f32,
        translations: &NewsTranslationController,
        theme: &Theme,
        locale: Locale,
        first_visible_row_idx: usize,
    ) -> f32 {
        if wire_ids.is_empty() || self.rows.is_empty() {
            return 0.0;
        }
        let width_px = quantize_width_px(feed_w);
        let loc_hash = locale_hash(locale);
        let title_ts = theme.text_style(TextRole::PanelTitle, theme.palette.text_primary);
        let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
        let (title_fs, title_lh) = (title_ts.font_size.0, title_ts.line_height);
        let (body_fs, body_lh) = (body_ts.font_size.0, body_ts.line_height);
        let badge_w_bits = badge_width_px.to_bits();
        let title_fs_bits = title_fs.to_bits();
        let title_lh_bits = title_lh.to_bits();
        let body_fs_bits = body_fs.to_bits();
        let body_lh_bits = body_lh.to_bits();
        let has_exact_for_width = self.cached_exact_widths.contains(&width_px);

        let mut updates: Vec<(usize, ExactRowMetrics)> = Vec::with_capacity(wire_ids.len());
        for (row_idx, row) in self.rows.iter().enumerate() {
            let DisplayRow::Item { wire_id } = row else {
                continue;
            };
            if !wire_ids.iter().any(|w| w == wire_id) {
                continue;
            }
            let Some(item_idx) = self.index_of(wire_id.as_str()) else {
                continue;
            };
            let Some(item) = self.items.get_mut(item_idx) else {
                continue;
            };
            let tr_opt = if !translations.is_showing_original(item.wire_id.as_str()) {
                translations.peek_translated(item.wire_id.as_str(), locale)
            } else {
                None
            };
            let tr_rev = u64::from(tr_opt.is_some());
            let metrics = if let Some((w, rev, lh, cached)) = item.cached_exact
                && w == width_px
                && rev == tr_rev
                && lh == loc_hash
            {
                cached
            } else if has_exact_for_width
                && let Some(&cached) = self.exact_heights.get(&ExactHeightKey {
                    wire_id: item.wire_id.clone(),
                    width_px,
                    tr_rev,
                    locale_hash: loc_hash,
                })
            {
                item.cached_exact = Some((width_px, tr_rev, loc_hash, cached));
                cached
            } else if let Some(est) = item.cached_est
                && est.matches(
                    width_px,
                    badge_w_bits,
                    title_fs_bits,
                    title_lh_bits,
                    body_fs_bits,
                    body_lh_bits,
                    tr_rev,
                    loc_hash,
                )
            {
                est.metrics
            } else {
                let (title_slice, content_slice) = match tr_opt {
                    Some(tr) => (
                        tr.title.as_deref().or(item.raw.title.as_deref()),
                        tr.content.as_str(),
                    ),
                    None => (item.raw.title.as_deref(), item.raw.content.as_str()),
                };
                let computed = estimate_row_shape_with_metrics(
                    NewsViewMode::Feed,
                    feed_w,
                    badge_width_px,
                    title_slice,
                    content_slice,
                    title_fs,
                    title_lh,
                    body_fs,
                    body_lh,
                );
                item.cached_est = Some(CachedEstShape {
                    width_px,
                    badge_w_bits,
                    title_fs_bits,
                    title_lh_bits,
                    body_fs_bits,
                    body_lh_bits,
                    tr_rev,
                    locale_hash: loc_hash,
                    metrics: computed,
                });
                computed
            };
            updates.push((row_idx, metrics));
        }

        self.reconcile_visible_heights(&updates, first_visible_row_idx)
    }

    pub fn reconcile_visible_heights(
        &mut self,
        updates: &[(usize, ExactRowMetrics)],
        first_visible_row_idx: usize,
    ) -> f32 {
        if updates.is_empty() || self.rows.is_empty() {
            return 0.0;
        }
        let mut earliest_changed: Option<usize> = None;
        let mut scroll_delta = 0.0_f64;

        for &(row_idx, metrics) in updates {
            if row_idx >= self.row_heights.len() || row_idx >= self.row_shapes.len() {
                continue;
            }
            if !(metrics.total_h.is_finite() && metrics.total_h > 0.0) {
                continue;
            }
            let old_h = self.row_heights[row_idx];
            let old_shape = self.row_shapes[row_idx];
            if (metrics.total_h - old_h).abs() > 1e-4 || old_shape != metrics.shape {
                self.row_heights[row_idx] = metrics.total_h;
                self.row_shapes[row_idx] = metrics.shape;
                if row_idx < first_visible_row_idx {
                    let old_clean = if old_h.is_finite() && old_h >= 0.0 {
                        old_h
                    } else {
                        0.0
                    };
                    scroll_delta += f64::from(metrics.total_h) - f64::from(old_clean);
                }
                earliest_changed = Some(earliest_changed.map_or(row_idx, |prev| prev.min(row_idx)));
            }
        }

        if let Some(start_idx) = earliest_changed {
            let mut cursor = self.row_offsets[start_idx];
            if !cursor.is_finite() || cursor < 0.0 {
                cursor = 0.0;
            }
            for idx in start_idx..self.row_heights.len() {
                self.row_offsets[idx] = cursor;
                let h = self.row_heights[idx];
                cursor += if h.is_finite() && h >= 0.0 { h } else { 0.0 };
            }
            self.total_height = cursor;
        }

        if scroll_delta.is_finite() {
            scroll_delta as f32
        } else {
            0.0
        }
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
        let Some(anchor_row_idx) = self
            .rows
            .iter()
            .position(|row| matches!(row, DisplayRow::Item { wire_id } if wire_id == anchor_id))
        else {
            return 0;
        };
        let inserted_set: AHashSet<&str> = inserted_wire_ids.iter().map(|s| s.as_str()).collect();
        let mut added = 0usize;
        for row in &self.rows[..anchor_row_idx] {
            if let DisplayRow::Item { wire_id } = row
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
        let count = match self.rows.get(cur_row_idx) {
            Some(DisplayRow::DayHeader { count, .. }) => *count,
            _ => 0,
        };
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
            count,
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
        let mut warm = NewsWarm {
            account_id,
            items: self
                .items
                .iter()
                .take(WARM_MAX_ITEMS)
                .map(|indexed| indexed.raw.clone())
                .collect(),
            selected_wire_id,
            scroll_y,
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
    ) -> bool {
        if warm.account_id.is_empty() || current_account_id != Some(warm.account_id.as_str()) {
            return false;
        }
        self.clear();
        let items: Vec<NewsItem> = warm.items.iter().take(WARM_MAX_ITEMS).cloned().collect();
        let _ = self.ingest_snapshot(items, zone);
        true
    }

    fn insert_raw_batch(&mut self, mut raw_items: Vec<NewsItem>, zone: UtcOffset) -> IngestOutcome {
        let oldest_ts = (self.items.len() >= MAX_SESSION_ITEMS)
            .then(|| self.items.back().map(|oldest| oldest.raw.published_at_ms))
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
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let mut indexed = IndexedNewsItem::index_item(raw, self.next_seq, zone);
            indexed.cluster_id = self.assign_to_cluster(&indexed);
            let wire_id = indexed.wire_id.clone();

            let is_newest_front = self
                .items
                .front()
                .is_none_or(|head| compare_items_newest_first(&indexed, head).is_lt());
            if is_newest_front {
                let mut evicted_wire_ids = Vec::new();
                if self.items.len() >= MAX_SESSION_ITEMS
                    && let Some(evicted) = self.items.pop_back()
                {
                    self.retire_from_cluster(&evicted.wire_id);
                    self.id_index.remove(evicted.wire_id.as_str());
                    evicted_wire_ids.push(evicted.wire_id);
                }
                self.items.push_front(indexed);
                self.head_offset -= 1;
                self.id_index.insert(wire_id.clone(), self.head_offset);
                return IngestOutcome {
                    inserted_wire_ids: vec![wire_id],
                    evicted_wire_ids,
                    total_items: self.items.len(),
                };
            }

            let mut inserted_wire_ids = vec![wire_id];
            let mut evicted_wire_ids = Vec::new();
            self.items.push_back(indexed);
            self.items
                .make_contiguous()
                .sort_by(compare_items_newest_first);
            while self.items.len() > MAX_SESSION_ITEMS {
                if let Some(evicted) = self.items.pop_back() {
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
        let mut filtered: Vec<NewsItem> = Vec::with_capacity(raw_items.len());
        let current_front_ts = self.items.front().map(|head| head.raw.published_at_ms);
        let mut all_strictly_newer = true;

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
            if current_front_ts.is_some_and(|front| raw.published_at_ms < front) {
                all_strictly_newer = false;
            }
            filtered.push(raw);
        }

        if filtered.is_empty() {
            return IngestOutcome {
                inserted_wire_ids,
                evicted_wire_ids,
                total_items: self.items.len(),
            };
        }

        if all_strictly_newer && filtered.len() <= 64 {
            filtered.sort_by_key(|a| a.published_at_ms);
            for raw in filtered {
                self.next_seq = self.next_seq.wrapping_add(1).max(1);
                let mut indexed = IndexedNewsItem::index_item(raw, self.next_seq, zone);
                indexed.cluster_id = self.assign_to_cluster(&indexed);
                let wire_id = indexed.wire_id.clone();
                if self.items.len() >= MAX_SESSION_ITEMS
                    && let Some(evicted) = self.items.pop_back()
                {
                    self.retire_from_cluster(&evicted.wire_id);
                    self.id_index.remove(evicted.wire_id.as_str());
                    evicted_wire_ids.push(evicted.wire_id);
                }
                self.items.push_front(indexed);
                self.head_offset -= 1;
                self.id_index.insert(wire_id.clone(), self.head_offset);
                inserted_wire_ids.push(wire_id);
            }
            return IngestOutcome {
                inserted_wire_ids,
                evicted_wire_ids,
                total_items: self.items.len(),
            };
        }

        for raw in filtered {
            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let mut indexed = IndexedNewsItem::index_item(raw, self.next_seq, zone);
            indexed.cluster_id = self.assign_to_cluster(&indexed);
            inserted_wire_ids.push(indexed.wire_id.clone());
            self.items.push_back(indexed);
        }

        if !inserted_wire_ids.is_empty() {
            self.items
                .make_contiguous()
                .sort_by(compare_items_newest_first);
            while self.items.len() > MAX_SESSION_ITEMS {
                if let Some(evicted) = self.items.pop_back() {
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
        self.head_offset = 0;
        let cap = self.id_index.capacity();
        if cap < self.items.len() {
            self.id_index.reserve(self.items.len() - cap);
        }
        for (idx, item) in self.items.iter().enumerate() {
            self.id_index.insert(item.wire_id.clone(), idx as i64);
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
            cluster.members.retain(|m| m.wire_id != wire_id);
            if cluster.members.is_empty() {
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
                .get_by_id(head_id.as_str())
                .map(|it| it.fingerprint)
                .or_else(|| {
                    self.items
                        .iter()
                        .find(|it| it.wire_id == head_id)
                        .map(|it| it.fingerprint)
                });
            if let Some(fp) = head_fp
                && let Some(cluster) = self.clusters.get_mut(&cid)
            {
                cluster.fingerprint = fp;
            }
        }
    }
}

struct FilterMatchCtx<'a> {
    config: &'a NewsConfig,
    search_lower: &'a str,
    has_any_tr: bool,
    translations: &'a NewsTranslationController,
    locale: Locale,
}

impl FilterMatchCtx<'_> {
    fn matches(&self, item: &IndexedNewsItem) -> bool {
        if !self.config.categories.contains(item.raw.kind) {
            return false;
        }
        if !self.search_lower.is_empty() {
            let in_orig = item.search_haystack_lower.contains(self.search_lower);
            let in_tr = !in_orig
                && self.has_any_tr
                && self
                    .translations
                    .peek_search_haystack(item.wire_id.as_str(), self.locale)
                    .is_some_and(|hay| hay.contains(self.search_lower));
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

    let member = ClusterMember {
        wire_id: item.wire_id.clone(),
        published_at_ms: item.raw.published_at_ms,
    };

    if let Some(cid) = matched_cid {
        if let Some(cluster) = clusters.get_mut(&cid) {
            let was_earlier = item_ts < cluster.head_ts_ms;
            cluster.members.push(member);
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
    let mut members = SmallVec::new();
    members.push(member);
    let cluster = DedupCluster {
        head_wire_id: item.wire_id.clone(),
        members,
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
