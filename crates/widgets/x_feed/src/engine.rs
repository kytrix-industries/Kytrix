use std::{cmp::Ordering, collections::VecDeque, ops::Range};

use ahash::{AHashMap, AHashSet};
use i18n::locale::Locale;
use kytrix_model::domains::{XPost, XSelection, XSelectionStatus, XUserProfile};
use smallvec::SmallVec;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    math::clamp_f32,
    theme::{TextRole, Theme},
};

use crate::{
    clock::{LocalDate, local_date_and_hms},
    config::XFeedConfig,
    entities::{PostEntities, PostEntity, SpotCatalogIndex, extract_xpost_entities},
    text::{
        DAY_HEADER_HEIGHT_PX, ExactRowMetrics, MAX_GUTTER_KEYWORD_BADGES, RowMeasureInput,
        RowShapeFlags, RowShapeKey, compute_row_columns, day_header_metrics,
        estimate_row_height_with_font, flatten_segments, fold_lowercase, post_display_parts,
        post_effective_media, push_folded_lowercase, text_translation_flags,
    },
    translation::XFeedTranslationController,
};

pub const MAX_SESSION_POSTS: usize = 1_000;
pub const MAX_EXACT_HEIGHT_CACHE: usize = 4_096;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ExactHeightKey {
    pub post_id: u64,
    pub width_px: u16,
    pub tr_rev: u64,
    pub locale_hash: u64,
    pub flags: u8,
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
    post_id: u64,
    feed_w: f32,
    tr_rev: u64,
    locale: Locale,
    flags: RowShapeFlags,
) -> ExactHeightKey {
    ExactHeightKey {
        post_id,
        width_px: quantize_width_px(feed_w),
        tr_rev,
        locale_hash: locale_hash(locale),
        flags: flags.pack_bits(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedPost {
    pub canonical_id: u64,
    pub raw: XPost,
    pub author_user_id: u64,
    pub reposter_user_id: Option<u64>,
    pub is_repost: bool,
    pub has_quote: bool,
    pub has_media: bool,
    pub body_text: SmolStr,
    pub quote_text: Option<SmolStr>,
    pub search_haystack_lower: SmolStr,
    pub needs_tr_en: bool,
    pub needs_tr_zh: bool,
    pub local_date: LocalDate,
    pub hms: (u8, u8, u8),
    pub entities: PostEntities,
    pub entities_gen: u64,
    pub seq: u64,
}

impl IndexedPost {
    pub fn from_raw(
        raw: XPost,
        seq: u64,
        zone: UtcOffset,
        catalog_index: &SpotCatalogIndex,
    ) -> Self {
        let canonical_id = raw.canonical_root_id();
        let parts = post_display_parts(&raw);
        let author_user_id = parts.primary_content.x_user_id;
        let reposter_user_id = parts.reposter_user_id;
        let is_repost = parts.is_repost;
        let has_quote = parts.quoted_content.is_some();
        let has_media = !post_effective_media(&raw).is_empty();
        let body_text = flatten_segments(&parts.primary_content.text_segments);
        let quote_text = parts
            .quoted_content
            .map(|q| flatten_segments(&q.text_segments))
            .filter(|q| !q.is_empty());

        let cap = body_text.len() + quote_text.as_ref().map_or(0, |q| q.len() + 1);
        let mut hay = String::with_capacity(cap);
        push_folded_lowercase(&mut hay, body_text.as_str());
        if let Some(q) = &quote_text {
            hay.push(' ');
            push_folded_lowercase(&mut hay, q.as_str());
        }
        let (needs_tr_en, needs_tr_zh) =
            text_translation_flags(body_text.as_str(), quote_text.as_deref());
        let (local_date, h, m, s) = local_date_and_hms(raw.content.timestamp_ms, zone);
        let entities = extract_xpost_entities(&raw, catalog_index);

        Self {
            canonical_id,
            raw,
            author_user_id,
            reposter_user_id,
            is_repost,
            has_quote,
            has_media,
            body_text,
            quote_text,
            search_haystack_lower: SmolStr::new(hay),
            needs_tr_en,
            needs_tr_zh,
            local_date,
            hms: (h, m, s),
            entities,
            entities_gen: catalog_index.resolution_gen(),
            seq,
        }
    }

    pub fn monitored_owner_id(&self) -> u64 {
        self.reposter_user_id.unwrap_or(self.author_user_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RowSlotKey {
    DayHeader(LocalDate),
    Post(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayRow {
    DayHeader {
        date: LocalDate,
        count: u32,
    },
    Post {
        post_id: u64,
        is_starred: bool,
        gutter_keyword_badges: u8,
    },
}

impl DisplayRow {
    pub const fn slot_key(self) -> RowSlotKey {
        match self {
            Self::DayHeader { date, .. } => RowSlotKey::DayHeader(date),
            Self::Post { post_id, .. } => RowSlotKey::Post(post_id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyDayHeaderState {
    pub date: LocalDate,
    pub count: u32,
    pub push_y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnchor {
    pub post_id: u64,
    pub rel_offset: f32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IngestOutcome {
    pub inserted_post_ids: Vec<u64>,
    pub updated_post_ids: Vec<u64>,
    pub evicted_post_ids: Vec<u64>,
    pub total_posts: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SelectionsSummary {
    pub total: usize,
    pub active: usize,
    pub paused_by_quota: usize,
    pub quota_limit: u32,
    pub swaps_used_30d: u32,
    pub swaps_limit_30d: u32,
}

fn compare_posts_newest_first(a: &IndexedPost, b: &IndexedPost) -> Ordering {
    b.raw
        .content
        .timestamp_ms
        .cmp(&a.raw.content.timestamp_ms)
        .then_with(|| b.canonical_id.cmp(&a.canonical_id))
        .then_with(|| b.seq.cmp(&a.seq))
}

#[inline]
fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if haystack.len() < n {
        return false;
    }
    let first = needle_lower[0];
    let limit = haystack.len() - n;
    let mut i = 0usize;
    while i <= limit {
        if haystack[i].to_ascii_lowercase() == first {
            let mut matched = true;
            let mut j = 1usize;
            while j < n {
                if haystack[i + j].to_ascii_lowercase() != needle_lower[j] {
                    matched = false;
                    break;
                }
                j += 1;
            }
            if matched {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[inline]
fn contains_ci(haystack: &str, needle_lower: &str, needle_is_ascii: bool) -> bool {
    if needle_is_ascii && haystack.is_ascii() {
        contains_ascii_ci(haystack.as_bytes(), needle_lower.as_bytes())
    } else {
        fold_lowercase(haystack).contains(needle_lower)
    }
}

#[inline]
fn count_deduped_keywords_capped(haystack_lower: &str, keywords: &[&str]) -> u8 {
    if haystack_lower.is_empty() || keywords.is_empty() {
        return 0;
    }
    let mut count = 0u8;
    for &kw in keywords {
        if haystack_lower.contains(kw) {
            count += 1;
            if count as usize >= MAX_GUTTER_KEYWORD_BADGES {
                break;
            }
        }
    }
    count
}

pub struct XFeedEngine {
    pub posts: VecDeque<IndexedPost>,
    pub id_index: AHashMap<u64, i64>,
    head_offset: i64,
    pub profiles: AHashMap<u64, XUserProfile>,
    pub selections: Vec<XSelection>,
    pub quota_limit: u32,
    pub rows: Vec<DisplayRow>,
    pub row_offsets: Vec<f32>,
    pub row_heights: Vec<f32>,
    pub row_shapes: Vec<RowShapeKey>,
    pub day_headers: Vec<(usize, LocalDate, u32)>,
    pub exact_heights: AHashMap<ExactHeightKey, ExactRowMetrics>,
    pub total_height: f32,
    pub matched_count: usize,
    pub unseen_above_count: usize,
    pub unseen_starred_count: usize,
    next_seq: u64,
    scratch_matched: Vec<(usize, bool)>,
}

impl Default for XFeedEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl XFeedEngine {
    pub fn new() -> Self {
        Self {
            posts: VecDeque::new(),
            id_index: AHashMap::new(),
            head_offset: 0,
            profiles: AHashMap::new(),
            selections: Vec::new(),
            quota_limit: 0,
            rows: Vec::new(),
            row_offsets: Vec::new(),
            row_heights: Vec::new(),
            row_shapes: Vec::new(),
            day_headers: Vec::new(),
            exact_heights: AHashMap::new(),
            total_height: 0.0,
            matched_count: 0,
            unseen_above_count: 0,
            unseen_starred_count: 0,
            next_seq: 0,
            scratch_matched: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.posts.clear();
        self.id_index.clear();
        self.head_offset = 0;
        self.profiles.clear();
        self.selections.clear();
        self.quota_limit = 0;
        self.rows.clear();
        self.row_offsets.clear();
        self.row_heights.clear();
        self.row_shapes.clear();
        self.day_headers.clear();
        self.exact_heights.clear();
        self.total_height = 0.0;
        self.matched_count = 0;
        self.unseen_above_count = 0;
        self.unseen_starred_count = 0;
        self.next_seq = 0;
        self.scratch_matched.clear();
    }

    pub fn set_quota_limit(&mut self, limit: u32) {
        self.quota_limit = limit;
    }

    pub fn set_selections(&mut self, selections: Vec<XSelection>) {
        for sel in &selections {
            if let Some(prof) = &sel.profile {
                self.upsert_profile(prof.clone());
            }
        }
        self.selections = selections;
    }

    pub fn upsert_profile(&mut self, profile: XUserProfile) {
        if profile.x_user_id == 0 {
            return;
        }
        match self.profiles.get(&profile.x_user_id) {
            Some(existing) if existing.revision > profile.revision => {}
            _ => {
                self.profiles.insert(profile.x_user_id, profile);
            }
        }
    }

    pub fn profile(&self, x_user_id: u64) -> Option<&XUserProfile> {
        self.profiles.get(&x_user_id)
    }

    pub fn author_handle(&self, x_user_id: u64) -> Option<&str> {
        self.profiles
            .get(&x_user_id)
            .map(|p| p.username.as_str())
            .filter(|s| !s.is_empty())
    }

    pub fn author_display_name(&self, x_user_id: u64) -> Option<&str> {
        self.profiles
            .get(&x_user_id)
            .map(|p| {
                if p.display_name.trim().is_empty() {
                    p.username.as_str()
                } else {
                    p.display_name.as_str()
                }
            })
            .filter(|s| !s.is_empty())
    }

    pub fn is_user_followed(&self, x_user_id: u64) -> bool {
        self.selections.iter().any(|s| s.x_user_id == x_user_id)
    }

    pub fn selections_summary(&self) -> SelectionsSummary {
        let mut active = 0usize;
        let mut paused_by_quota = 0usize;
        let mut swaps_used_30d = 0u32;
        let mut swaps_limit_30d = 0u32;
        for sel in &self.selections {
            match sel.status {
                XSelectionStatus::Active => active += 1,
                XSelectionStatus::PausedByQuota => paused_by_quota += 1,
            }
            swaps_used_30d = swaps_used_30d.max(sel.swaps_used_30d);
            swaps_limit_30d = swaps_limit_30d.max(sel.swaps_limit_30d);
        }
        SelectionsSummary {
            total: self.selections.len(),
            active,
            paused_by_quota,
            quota_limit: self.quota_limit,
            swaps_used_30d,
            swaps_limit_30d,
        }
    }

    #[inline(always)]
    pub fn index_of(&self, canonical_id: u64) -> Option<usize> {
        let &slot = self.id_index.get(&canonical_id)?;
        usize::try_from(slot - self.head_offset).ok()
    }

    pub fn get_by_id(&self, canonical_id: u64) -> Option<&IndexedPost> {
        self.index_of(canonical_id)
            .and_then(|idx| self.posts.get(idx))
    }

    pub const fn unseen_starred_count(&self) -> usize {
        self.unseen_starred_count
    }

    pub fn clear_unseen_above(&mut self) {
        self.unseen_above_count = 0;
        self.unseen_starred_count = 0;
    }

    pub fn clear_exact_heights(&mut self) {
        self.exact_heights.clear();
    }

    pub fn regroup_timezone(&mut self, zone: UtcOffset) {
        for post in &mut self.posts {
            let (local_date, h, m, s) = local_date_and_hms(post.raw.content.timestamp_ms, zone);
            post.local_date = local_date;
            post.hms = (h, m, s);
        }
    }

    pub fn refresh_entities_if_needed(&mut self, catalog_index: &SpotCatalogIndex) -> bool {
        let target_gen = catalog_index.resolution_gen();
        let mut changed = false;
        let mut chip_presence_changed = false;
        for post in &mut self.posts {
            if post.entities_gen == target_gen {
                continue;
            }
            let prev_has_chips = !post.entities.chips.is_empty();
            let next = extract_xpost_entities(&post.raw, catalog_index);
            let next_has_chips = !next.chips.is_empty();
            if post.entities != next {
                changed = true;
                if prev_has_chips != next_has_chips {
                    chip_presence_changed = true;
                }
                post.entities = next;
            }
            post.entities_gen = target_gen;
        }
        if chip_presence_changed {
            self.exact_heights.clear();
        }
        changed
    }

    pub fn ingest_posts(
        &mut self,
        raw_posts: Vec<XPost>,
        profiles: Vec<XUserProfile>,
        zone: UtcOffset,
        catalog_index: &SpotCatalogIndex,
    ) -> IngestOutcome {
        for profile in profiles {
            self.upsert_profile(profile);
        }
        let mut outcome = IngestOutcome::default();
        if raw_posts.is_empty() {
            outcome.total_posts = self.posts.len();
            return outcome;
        }

        let mut needs_reindex = false;
        for raw in raw_posts {
            let canonical_id = raw.canonical_root_id();
            if canonical_id == 0 {
                continue;
            }

            if !needs_reindex
                && let Some(existing_idx) = self.index_of(canonical_id)
                && let Some(existing) = self.posts.get_mut(existing_idx)
            {
                if raw.content.post_id >= existing.raw.content.post_id {
                    let seq = existing.seq;
                    *existing = IndexedPost::from_raw(raw, seq, zone, catalog_index);
                    self.exact_heights.retain(|k, _| k.post_id != canonical_id);
                    if !outcome.updated_post_ids.contains(&canonical_id) {
                        outcome.updated_post_ids.push(canonical_id);
                    }
                }
                continue;
            }
            if needs_reindex
                && let Some(existing) = self
                    .posts
                    .iter_mut()
                    .find(|p| p.canonical_id == canonical_id)
            {
                if raw.content.post_id >= existing.raw.content.post_id {
                    let seq = existing.seq;
                    *existing = IndexedPost::from_raw(raw, seq, zone, catalog_index);
                    self.exact_heights.retain(|k, _| k.post_id != canonical_id);
                    if !outcome.updated_post_ids.contains(&canonical_id) {
                        outcome.updated_post_ids.push(canonical_id);
                    }
                }
                continue;
            }

            self.next_seq = self.next_seq.wrapping_add(1).max(1);
            let indexed = IndexedPost::from_raw(raw, self.next_seq, zone, catalog_index);

            let push_front_fast = !needs_reindex
                && self.posts.front().is_none_or(|front| {
                    compare_posts_newest_first(&indexed, front) == Ordering::Less
                });

            if push_front_fast {
                self.posts.push_front(indexed);
                self.head_offset -= 1;
                self.id_index.insert(canonical_id, self.head_offset);
            } else {
                let pos = self
                    .posts
                    .binary_search_by(|probe| compare_posts_newest_first(probe, &indexed))
                    .unwrap_or_else(|i| i);
                self.posts.insert(pos, indexed);
                needs_reindex = true;
            }
            outcome.inserted_post_ids.push(canonical_id);
        }

        while self.posts.len() > MAX_SESSION_POSTS {
            if let Some(evicted) = self.posts.pop_back() {
                self.id_index.remove(&evicted.canonical_id);
                self.exact_heights
                    .retain(|k, _| k.post_id != evicted.canonical_id);
                outcome.evicted_post_ids.push(evicted.canonical_id);
            }
        }

        if needs_reindex {
            self.rebuild_id_index();
        }

        outcome.total_posts = self.posts.len();
        outcome
    }

    fn rebuild_id_index(&mut self) {
        self.id_index.clear();
        self.head_offset = 0;
        self.id_index.reserve(self.posts.len());
        for (idx, post) in self.posts.iter().enumerate() {
            self.id_index.insert(post.canonical_id, idx as i64);
        }
    }

    pub fn is_post_starred_account(&self, post: &IndexedPost, config: &XFeedConfig) -> bool {
        let owner = post.monitored_owner_id();
        config.is_starred_user(owner) && self.is_user_followed(owner)
    }

    pub fn is_post_muted(&self, post: &IndexedPost, config: &XFeedConfig) -> bool {
        let owner = post.monitored_owner_id();
        if config.is_muted_user(owner) && self.is_user_followed(owner) {
            return true;
        }
        config
            .filter
            .mute_keywords
            .iter()
            .any(|kw| !kw.is_empty() && post.search_haystack_lower.contains(kw.as_str()))
    }

    pub fn count_matched_highlight_keywords_capped(
        &self,
        post: &IndexedPost,
        config: &XFeedConfig,
    ) -> u8 {
        let keywords = &config.filter.highlight_keywords;
        if keywords.is_empty() || post.search_haystack_lower.is_empty() {
            return 0;
        }
        let hay = post.search_haystack_lower.as_str();
        let mut seen = [""; MAX_GUTTER_KEYWORD_BADGES];
        let mut count = 0usize;
        for kw in keywords {
            let s = kw.as_str();
            if s.is_empty() || !hay.contains(s) || seen[..count].contains(&s) {
                continue;
            }
            seen[count] = s;
            count += 1;
            if count >= MAX_GUTTER_KEYWORD_BADGES {
                break;
            }
        }
        count as u8
    }

    pub fn collect_matched_highlight_keywords<'a>(
        &self,
        post: &IndexedPost,
        config: &'a XFeedConfig,
        out: &mut SmallVec<[&'a str; 4]>,
    ) {
        out.clear();
        let keywords = &config.filter.highlight_keywords;
        if keywords.is_empty() || post.search_haystack_lower.is_empty() {
            return;
        }
        let hay = post.search_haystack_lower.as_str();
        for kw in keywords {
            let s = kw.as_str();
            if !s.is_empty() && hay.contains(s) && !out.contains(&s) {
                out.push(s);
            }
        }
    }

    pub fn is_post_alert_priority(&self, post: &IndexedPost, config: &XFeedConfig) -> bool {
        self.is_post_starred_account(post, config)
            || self.count_matched_highlight_keywords_capped(post, config) > 0
    }

    fn matches_search_fast(
        post: &IndexedPost,
        needle_lower: &str,
        needle_is_ascii: bool,
        matched_profiles: &[u64],
        translations: &XFeedTranslationController,
        has_translations: bool,
        locale: Locale,
    ) -> bool {
        if post.search_haystack_lower.contains(needle_lower) {
            return true;
        }
        if has_translations
            && let Some(tr_hay) = translations.peek_search_haystack(post.canonical_id, locale)
            && tr_hay.contains(needle_lower)
        {
            return true;
        }
        if !matched_profiles.is_empty()
            && (matched_profiles.contains(&post.author_user_id)
                || post
                    .reposter_user_id
                    .is_some_and(|uid| matched_profiles.contains(&uid)))
        {
            return true;
        }
        for chip in &post.entities.chips {
            let sym = match chip {
                PostEntity::SpotTicker(t) => t.symbol.as_str(),
                PostEntity::Cashtag(s) | PostEntity::Hashtag(s) => s.as_str(),
            };
            if contains_ci(sym, needle_lower, needle_is_ascii) {
                return true;
            }
        }
        false
    }

    pub fn rebuild_projection(
        &mut self,
        config: &XFeedConfig,
        search_needle_lower: &str,
        author_focus: Option<u64>,
        feed_w: f32,
        translations: &XFeedTranslationController,
        theme: &Theme,
        locale: Locale,
    ) {
        self.rows.clear();
        self.row_offsets.clear();
        self.row_heights.clear();
        self.row_shapes.clear();
        self.day_headers.clear();
        self.scratch_matched.clear();

        let mut active_starred_ids: SmallVec<[u64; 8]> = SmallVec::new();
        if !config.starred_user_ids.is_empty() && !self.selections.is_empty() {
            for &uid in &config.starred_user_ids {
                if self.is_user_followed(uid) {
                    active_starred_ids.push(uid);
                }
            }
        }
        if config.filter.starred_only && active_starred_ids.is_empty() {
            self.matched_count = 0;
            self.total_height = 0.0;
            return;
        }

        let mut active_muted_ids: SmallVec<[u64; 8]> = SmallVec::new();
        if !config.muted_user_ids.is_empty() && !self.selections.is_empty() {
            for &uid in &config.muted_user_ids {
                if self.is_user_followed(uid) {
                    active_muted_ids.push(uid);
                }
            }
        }
        let mut mute_keywords: SmallVec<[&str; 8]> = SmallVec::new();
        for kw in &config.filter.mute_keywords {
            let s = kw.as_str();
            if !s.is_empty() {
                mute_keywords.push(s);
            }
        }
        let has_mute_users = !active_muted_ids.is_empty();
        let has_mute_kw = !mute_keywords.is_empty();
        let has_starred_users = !active_starred_ids.is_empty();
        let show_reposts = config.filter.show_reposts;
        let show_quotes = config.filter.show_quotes;
        let media_only = config.filter.media_only;
        let starred_only = config.filter.starred_only;
        let has_translations = translations.cache_len() > 0;

        let needle = search_needle_lower.trim();
        let has_needle = !needle.is_empty();
        let needle_is_ascii = needle.is_ascii();
        let mut matched_profiles: SmallVec<[u64; 8]> = SmallVec::new();
        if has_needle {
            for (&uid, prof) in &self.profiles {
                if contains_ci(prof.username.as_str(), needle, needle_is_ascii)
                    || contains_ci(prof.display_name.as_str(), needle, needle_is_ascii)
                {
                    matched_profiles.push(uid);
                }
            }
        }

        for (idx, post) in self.posts.iter().enumerate() {
            let owner = post.monitored_owner_id();
            if has_mute_users && active_muted_ids.contains(&owner) {
                continue;
            }
            if has_mute_kw
                && mute_keywords
                    .iter()
                    .any(|&kw| post.search_haystack_lower.contains(kw))
            {
                continue;
            }
            if let Some(focus_uid) = author_focus
                && owner != focus_uid
            {
                continue;
            }
            if !show_reposts && post.is_repost {
                continue;
            }
            if !show_quotes && post.has_quote {
                continue;
            }
            if media_only && !post.has_media {
                continue;
            }
            let is_starred = has_starred_users && active_starred_ids.contains(&owner);
            if starred_only && !is_starred {
                continue;
            }
            if has_needle
                && !Self::matches_search_fast(
                    post,
                    needle,
                    needle_is_ascii,
                    &matched_profiles,
                    translations,
                    has_translations,
                    locale,
                )
            {
                continue;
            }
            self.scratch_matched.push((idx, is_starred));
        }

        self.matched_count = self.scratch_matched.len();
        if self.scratch_matched.is_empty() {
            self.total_height = 0.0;
            return;
        }

        let cols = compute_row_columns(feed_w, config.market.show_sparklines);
        let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
        let quote_ts = theme.text_style(TextRole::Meta, theme.palette.text_secondary);
        let body_fs = body_ts.font_size.value();
        let body_lh = body_ts.line_height;
        let quote_fs = quote_ts.font_size.value();
        let quote_lh = quote_ts.line_height;
        let tr_rev = translations.revision();
        let width_px = quantize_width_px(feed_w);
        let loc_hash = locale_hash(locale);
        let has_exact_cache = !self.exact_heights.is_empty();
        let show_thumbnails = config.filter.show_thumbnails;

        let mut hl_keywords: SmallVec<[&str; 8]> = SmallVec::new();
        if !cols.compact_gutter {
            for kw in &config.filter.highlight_keywords {
                let s = kw.as_str();
                if !s.is_empty() && !hl_keywords.contains(&s) {
                    hl_keywords.push(s);
                }
            }
        }
        let has_hl_keywords = !hl_keywords.is_empty();

        let mut y = 0.0_f32;
        let mut cursor = 0usize;
        while cursor < self.scratch_matched.len() {
            let group_date = self.posts[self.scratch_matched[cursor].0].local_date;
            let mut end = cursor + 1;
            while end < self.scratch_matched.len()
                && self.posts[self.scratch_matched[end].0].local_date == group_date
            {
                end += 1;
            }
            let group_count = (end - cursor) as u32;

            let header_row_idx = self.rows.len();
            let header_m = day_header_metrics();
            self.rows.push(DisplayRow::DayHeader {
                date: group_date,
                count: group_count,
            });
            self.row_offsets.push(y);
            self.row_heights.push(header_m.total_h);
            self.row_shapes.push(header_m.shape);
            self.day_headers
                .push((header_row_idx, group_date, group_count));
            y += header_m.total_h;

            for &(post_idx, is_starred) in &self.scratch_matched[cursor..end] {
                let post = &self.posts[post_idx];
                let gutter_keyword_badges = if has_hl_keywords {
                    count_deduped_keywords_capped(post.search_haystack_lower.as_str(), &hl_keywords)
                } else {
                    0
                };
                let flags = RowShapeFlags {
                    has_repost: post.is_repost,
                    has_quote: post.has_quote,
                    has_thumbnail: show_thumbnails && post.has_media,
                    has_chips: !post.entities.chips.is_empty(),
                    show_sparkline_rail: cols.show_sparkline_rail
                        && post.entities.primary_ticker.is_some(),
                    compact_gutter: cols.compact_gutter,
                    gutter_keyword_badges,
                };
                let cached = if has_exact_cache {
                    let key = ExactHeightKey {
                        post_id: post.canonical_id,
                        width_px,
                        tr_rev,
                        locale_hash: loc_hash,
                        flags: flags.pack_bits(),
                    };
                    self.exact_heights.get(&key).copied()
                } else {
                    None
                };
                let metrics = if let Some(cached) = cached {
                    cached
                } else {
                    let tr_post = if has_translations
                        && !translations.is_showing_original(post.canonical_id)
                    {
                        translations.peek_translated(post.canonical_id, locale)
                    } else {
                        None
                    };
                    let body_str = tr_post
                        .map(|t| t.body.as_str())
                        .unwrap_or(post.body_text.as_str());
                    let quote_str = tr_post
                        .and_then(|t| t.quote_body.as_deref())
                        .or(post.quote_text.as_deref());
                    let input = RowMeasureInput {
                        body_text: body_str,
                        quote_text: quote_str,
                        flags,
                        center_width_px: cols.center_width_px,
                        quote_text_width_px: cols.quote_text_width_px,
                    };
                    estimate_row_height_with_font(&input, body_fs, body_lh, quote_fs, quote_lh)
                };

                self.rows.push(DisplayRow::Post {
                    post_id: post.canonical_id,
                    is_starred,
                    gutter_keyword_badges,
                });
                self.row_offsets.push(y);
                self.row_heights.push(metrics.total_h);
                self.row_shapes.push(metrics.shape);
                y += metrics.total_h;
            }

            cursor = end;
        }

        self.total_height = y;
    }

    pub fn visible_window(&self, scroll_y: f32, viewport_h: f32, overscan: usize) -> Range<usize> {
        let len = self.rows.len();
        if len == 0 || !(viewport_h.is_finite() && viewport_h > 0.0) {
            return 0..0;
        }
        let sy = if scroll_y.is_finite() && scroll_y > 0.0 {
            scroll_y
        } else {
            0.0
        };
        let first_after = self.row_offsets.partition_point(|&offset| offset <= sy);
        let first_vis = first_after.saturating_sub(1);
        let start = first_vis.saturating_sub(overscan);

        let bottom = sy + viewport_h;
        let end_vis = self.row_offsets.partition_point(|&offset| offset < bottom);
        let end = (end_vis + overscan).min(len);
        start..end.max(start)
    }

    pub fn sticky_day_header(&self, scroll_y: f32) -> Option<StickyDayHeaderState> {
        if self.day_headers.is_empty() {
            return None;
        }
        let sy = if scroll_y.is_finite() && scroll_y > 0.0 {
            scroll_y
        } else {
            0.0
        };
        let pos = self
            .day_headers
            .partition_point(|&(row_idx, _, _)| self.row_offsets[row_idx] <= sy);
        let active_idx = pos.saturating_sub(1);
        let (_, date, count) = self.day_headers[active_idx];

        let push_y = if let Some(&(next_row_idx, _, _)) = self.day_headers.get(active_idx + 1) {
            let next_rel = self.row_offsets[next_row_idx] - sy;
            if next_rel < DAY_HEADER_HEIGHT_PX {
                clamp_f32(next_rel - DAY_HEADER_HEIGHT_PX, -DAY_HEADER_HEIGHT_PX, 0.0)
            } else {
                0.0
            }
        } else {
            0.0
        };

        Some(StickyDayHeaderState {
            date,
            count,
            push_y,
        })
    }

    pub fn current_anchor(&self, scroll_y: f32) -> Option<ScrollAnchor> {
        if !(scroll_y.is_finite() && scroll_y > 0.5) || self.rows.is_empty() {
            return None;
        }
        let idx = self
            .row_offsets
            .partition_point(|&offset| offset <= scroll_y);
        let start = idx.saturating_sub(1);
        for candidate in start..self.rows.len() {
            if let DisplayRow::Post { post_id, .. } = self.rows[candidate] {
                let top = self.row_offsets[candidate];
                let bottom = top + self.row_heights[candidate];
                if bottom > scroll_y {
                    return Some(ScrollAnchor {
                        post_id,
                        rel_offset: top - scroll_y,
                    });
                }
            }
        }
        None
    }

    pub fn restore_anchor(&self, anchor: ScrollAnchor, viewport_h: f32) -> Option<f32> {
        let idx = self.rows.iter().position(
            |r| matches!(r, DisplayRow::Post { post_id, .. } if *post_id == anchor.post_id),
        )?;
        let raw_y = self.row_offsets[idx] - anchor.rel_offset;
        let vp_h = if viewport_h.is_finite() && viewport_h > 0.0 {
            viewport_h
        } else {
            0.0
        };
        let max_scroll = (self.total_height - vp_h).max(0.0);
        Some(clamp_f32(raw_y, 0.0, max_scroll))
    }

    pub fn record_unseen_above(&mut self, inserted_ids: &[u64], anchor_post_id: Option<u64>) {
        if inserted_ids.is_empty() {
            return;
        }
        let anchor_row_idx = anchor_post_id.and_then(|aid| {
            self.rows
                .iter()
                .position(|r| matches!(r, DisplayRow::Post { post_id, .. } if *post_id == aid))
        });
        let limit = anchor_row_idx.unwrap_or(self.rows.len());
        let id_set: AHashSet<u64> = inserted_ids.iter().copied().collect();
        for row in &self.rows[..limit] {
            if let DisplayRow::Post {
                post_id,
                is_starred,
                gutter_keyword_badges,
            } = *row
                && id_set.contains(&post_id)
            {
                self.unseen_above_count = self.unseen_above_count.saturating_add(1);
                if is_starred || gutter_keyword_badges > 0 {
                    self.unseen_starred_count = self.unseen_starred_count.saturating_add(1);
                }
            }
        }
    }

    pub fn cache_exact_height(&mut self, key: ExactHeightKey, metrics: ExactRowMetrics) {
        if !(metrics.total_h.is_finite() && metrics.total_h > 0.0) {
            return;
        }
        if self.exact_heights.len() >= MAX_EXACT_HEIGHT_CACHE
            && !self.exact_heights.contains_key(&key)
        {
            self.exact_heights
                .retain(|k, _| self.id_index.contains_key(&k.post_id));
            if self.exact_heights.len() >= MAX_EXACT_HEIGHT_CACHE {
                let keep_w = key.width_px;
                self.exact_heights.retain(|k, _| k.width_px == keep_w);
            }
            if self.exact_heights.len() >= MAX_EXACT_HEIGHT_CACHE {
                self.exact_heights.clear();
            }
        }
        self.exact_heights.insert(key, metrics);
    }

    pub fn reconcile_exact_height(
        &mut self,
        row_idx: usize,
        key: ExactHeightKey,
        metrics: ExactRowMetrics,
        first_visible_idx: usize,
    ) -> f32 {
        self.cache_exact_height(key, metrics);
        if row_idx >= self.row_heights.len()
            || !(metrics.total_h.is_finite() && metrics.total_h > 0.0)
        {
            return 0.0;
        }
        let prev_h = self.row_heights[row_idx];
        let delta = metrics.total_h - prev_h;
        self.row_shapes[row_idx] = metrics.shape;
        if !(delta.is_finite() && delta.abs() > 0.01) {
            return 0.0;
        }
        self.row_heights[row_idx] = metrics.total_h;
        for offset in &mut self.row_offsets[row_idx + 1..] {
            *offset += delta;
        }
        self.total_height = (self.total_height + delta).max(0.0);
        if row_idx < first_visible_idx {
            delta
        } else {
            0.0
        }
    }
}
