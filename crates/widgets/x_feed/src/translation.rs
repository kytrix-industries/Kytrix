use std::collections::VecDeque;

use ahash::{AHashMap, AHashSet};
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};

use crate::text::push_folded_lowercase;

pub const MAX_TRANSLATION_CACHE: usize = 512;
pub const MAX_TRACKED_AUX_ENTRIES: usize = 2_000;
pub const TRANSLATION_BATCH_SIZE: usize = 4;

const fn locale_index(locale: Locale) -> usize {
    match locale {
        Locale::En => 0,
        Locale::ZhCn => 1,
    }
}

const fn index_locale(idx: usize) -> Locale {
    if idx == 0 { Locale::En } else { Locale::ZhCn }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranslatedPost {
    pub body: SmolStr,
    pub quote_body: Option<SmolStr>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum TranslationEntryState {
    #[default]
    Idle,
    Pending,
    Ready(TranslatedPost),
    Failed(SmolStr),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TranslationEntryRef<'a> {
    Idle,
    Pending,
    Ready(&'a TranslatedPost),
    Failed(&'a str),
}

impl TranslationEntryRef<'_> {
    pub fn to_owned_state(self) -> TranslationEntryState {
        match self {
            Self::Idle => TranslationEntryState::Idle,
            Self::Pending => TranslationEntryState::Pending,
            Self::Ready(tr) => TranslationEntryState::Ready(tr.clone()),
            Self::Failed(err) => TranslationEntryState::Failed(SmolStr::new(err)),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranslationBatchRequest {
    pub generation: u64,
    pub target_locale: Locale,
    pub post_ids: Vec<u64>,
    pub payload: Vec<(SmolStr, String)>,
}

#[derive(Clone, Debug)]
struct CacheSlot {
    value: TranslatedPost,
    search_haystack_lower: SmolStr,
    last_used_seq: u64,
}

fn build_translated_haystack(value: &TranslatedPost) -> SmolStr {
    let cap = value.body.len() + value.quote_body.as_ref().map_or(0, |q| q.len() + 1);
    let mut hay = String::with_capacity(cap);
    push_folded_lowercase(&mut hay, value.body.as_str());
    if let Some(quote) = &value.quote_body {
        hay.push(' ');
        push_folded_lowercase(&mut hay, quote.as_str());
    }
    SmolStr::new(hay)
}

pub struct XFeedTranslationController {
    cache: [AHashMap<u64, CacheSlot>; 2],
    use_seq: u64,
    pending: [AHashSet<u64>; 2],
    failed: [AHashMap<u64, SmolStr>; 2],
    show_original: AHashSet<u64>,
    manual_queue: VecDeque<u64>,
    auto_queue: VecDeque<u64>,
    generation: u64,
    revision: u64,
}

impl Default for XFeedTranslationController {
    fn default() -> Self {
        Self::new()
    }
}

impl XFeedTranslationController {
    pub fn new() -> Self {
        Self {
            cache: [AHashMap::new(), AHashMap::new()],
            use_seq: 0,
            pending: [AHashSet::new(), AHashSet::new()],
            failed: [AHashMap::new(), AHashMap::new()],
            show_original: AHashSet::new(),
            manual_queue: VecDeque::new(),
            auto_queue: VecDeque::new(),
            generation: 1,
            revision: 1,
        }
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn cache_len(&self) -> usize {
        self.cache[0].len() + self.cache[1].len()
    }

    pub fn pending_len(&self) -> usize {
        self.pending[0].len() + self.pending[1].len()
    }

    pub fn failed_len(&self) -> usize {
        self.failed[0].len() + self.failed[1].len()
    }

    pub fn show_original_len(&self) -> usize {
        self.show_original.len()
    }

    pub fn manual_queue_len(&self) -> usize {
        self.manual_queue.len()
    }

    pub fn auto_queue_len(&self) -> usize {
        self.auto_queue.len()
    }

    pub fn peek_state(&self, post_id: u64, locale: Locale) -> TranslationEntryRef<'_> {
        let li = locale_index(locale);
        if let Some(slot) = self.cache[li].get(&post_id) {
            return TranslationEntryRef::Ready(&slot.value);
        }
        if self.pending[li].contains(&post_id) {
            return TranslationEntryRef::Pending;
        }
        if let Some(err) = self.failed[li].get(&post_id) {
            return TranslationEntryRef::Failed(err.as_str());
        }
        TranslationEntryRef::Idle
    }

    pub fn state_for(&self, post_id: u64, locale: Locale) -> TranslationEntryState {
        self.peek_state(post_id, locale).to_owned_state()
    }

    pub fn peek_translated(&self, post_id: u64, locale: Locale) -> Option<&TranslatedPost> {
        let li = locale_index(locale);
        self.cache[li].get(&post_id).map(|slot| &slot.value)
    }

    pub fn peek_search_haystack(&self, post_id: u64, locale: Locale) -> Option<&str> {
        let li = locale_index(locale);
        self.cache[li]
            .get(&post_id)
            .map(|slot| slot.search_haystack_lower.as_str())
    }

    pub fn translated_for(&mut self, post_id: u64, locale: Locale) -> Option<&TranslatedPost> {
        let li = locale_index(locale);
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let slot = self.cache[li].get_mut(&post_id)?;
        slot.last_used_seq = seq;
        Some(&slot.value)
    }

    pub fn is_showing_original(&self, post_id: u64) -> bool {
        self.show_original.contains(&post_id)
    }

    pub fn toggle_show_original(&mut self, post_id: u64) -> bool {
        self.revision = self.revision.wrapping_add(1).max(1);
        if self.show_original.remove(&post_id) {
            false
        } else {
            self.insert_show_original(post_id);
            true
        }
    }

    pub fn set_show_original(&mut self, post_id: u64, show_original: bool) {
        self.revision = self.revision.wrapping_add(1).max(1);
        if show_original {
            self.insert_show_original(post_id);
        } else {
            self.show_original.remove(&post_id);
        }
    }

    fn insert_show_original(&mut self, post_id: u64) {
        if self.show_original.len() >= MAX_TRACKED_AUX_ENTRIES
            && !self.show_original.contains(&post_id)
            && let Some(&drop_key) = self.show_original.iter().next()
        {
            self.show_original.remove(&drop_key);
        }
        self.show_original.insert(post_id);
    }

    fn insert_failed(&mut self, li: usize, post_id: u64, reason: SmolStr) {
        if self.failed_len() >= MAX_TRACKED_AUX_ENTRIES && !self.failed[li].contains_key(&post_id) {
            if let Some(&drop_key) = self.failed[li].keys().next() {
                self.failed[li].remove(&drop_key);
            } else {
                let other = 1 - li;
                if let Some(&drop_key) = self.failed[other].keys().next() {
                    self.failed[other].remove(&drop_key);
                }
            }
        }
        self.failed[li].insert(post_id, reason);
    }

    pub fn invalidate_post(&mut self, post_id: u64) {
        for li in 0..2 {
            self.cache[li].remove(&post_id);
            self.failed[li].remove(&post_id);
            self.pending[li].remove(&post_id);
        }
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub fn prune_evicted(&mut self, evicted_post_ids: &[u64]) {
        if evicted_post_ids.is_empty() {
            return;
        }
        for &post_id in evicted_post_ids {
            self.show_original.remove(&post_id);
            for li in 0..2 {
                self.failed[li].remove(&post_id);
                self.pending[li].remove(&post_id);
            }
        }
        if !self.manual_queue.is_empty() || !self.auto_queue.is_empty() {
            let evicted_set: AHashSet<u64> = evicted_post_ids.iter().copied().collect();
            self.manual_queue.retain(|id| !evicted_set.contains(id));
            self.auto_queue.retain(|id| !evicted_set.contains(id));
        }
    }

    pub fn retain_live(&mut self, mut is_live: impl FnMut(u64) -> bool) {
        self.show_original.retain(|&id| is_live(id));
        for li in 0..2 {
            self.failed[li].retain(|&id, _| is_live(id));
            self.pending[li].retain(|&id| is_live(id));
        }
        self.manual_queue.retain(|&id| is_live(id));
        self.auto_queue.retain(|&id| is_live(id));
    }

    pub fn enqueue_manual(&mut self, post_id: u64, locale: Locale) {
        let li = locale_index(locale);
        self.failed[li].remove(&post_id);
        self.show_original.remove(&post_id);
        if self.cache[li].contains_key(&post_id) || self.pending[li].contains(&post_id) {
            return;
        }
        if !self.manual_queue.contains(&post_id) {
            self.manual_queue.push_back(post_id);
        }
    }

    pub fn enqueue_auto(&mut self, post_id: u64, needs_translation: bool, locale: Locale) {
        if !needs_translation {
            return;
        }
        let li = locale_index(locale);
        if self.cache[li].contains_key(&post_id)
            || self.pending[li].contains(&post_id)
            || self.failed[li].contains_key(&post_id)
        {
            return;
        }
        if self.manual_queue.contains(&post_id) || self.auto_queue.contains(&post_id) {
            return;
        }
        self.auto_queue.push_back(post_id);
    }

    pub fn retain_auto_queue(&mut self, keep: &AHashSet<u64>) {
        self.auto_queue.retain(|id| keep.contains(id));
    }

    pub fn take_next_batch(
        &mut self,
        locale: Locale,
        lookup: impl Fn(u64) -> Option<(SmolStr, Option<SmolStr>)>,
    ) -> Option<TranslationBatchRequest> {
        let li = locale_index(locale);
        let mut post_ids = Vec::with_capacity(TRANSLATION_BATCH_SIZE);
        let mut payload = Vec::with_capacity(TRANSLATION_BATCH_SIZE * 2);

        while post_ids.len() < TRANSLATION_BATCH_SIZE {
            let next_id = self
                .manual_queue
                .pop_front()
                .or_else(|| self.auto_queue.pop_front());
            let Some(post_id) = next_id else {
                break;
            };
            if self.cache[li].contains_key(&post_id) || self.pending[li].contains(&post_id) {
                continue;
            }
            let Some((body, quote_body)) = lookup(post_id) else {
                continue;
            };
            if body.trim().is_empty() && quote_body.as_deref().is_none_or(|q| q.trim().is_empty()) {
                continue;
            }
            self.pending[li].insert(post_id);
            if !body.trim().is_empty() {
                payload.push((format_smolstr!("{post_id}:b"), body.as_str().to_owned()));
            }
            if let Some(quote) = quote_body
                && !quote.trim().is_empty()
            {
                payload.push((format_smolstr!("{post_id}:q"), quote.as_str().to_owned()));
            }
            post_ids.push(post_id);
        }

        if post_ids.is_empty() {
            return None;
        }

        Some(TranslationBatchRequest {
            generation: self.generation,
            target_locale: locale,
            post_ids,
            payload,
        })
    }

    pub fn apply_batch_result(
        &mut self,
        generation: u64,
        locale: Locale,
        post_ids: &[u64],
        result: Result<Vec<(SmolStr, String)>, SmolStr>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let li = locale_index(locale);
        for &post_id in post_ids {
            self.pending[li].remove(&post_id);
        }

        match result {
            Ok(pairs) => {
                let mut grouped: AHashMap<u64, (Option<SmolStr>, Option<SmolStr>)> =
                    AHashMap::with_capacity(post_ids.len());
                for (tag, translated) in pairs {
                    if let Some(id_str) = tag.strip_suffix(":b")
                        && let Ok(post_id) = id_str.parse::<u64>()
                    {
                        let entry = grouped.entry(post_id).or_default();
                        entry.0 = Some(SmolStr::new(translated.trim()));
                    } else if let Some(id_str) = tag.strip_suffix(":q")
                        && let Ok(post_id) = id_str.parse::<u64>()
                    {
                        let entry = grouped.entry(post_id).or_default();
                        let trimmed = translated.trim();
                        if !trimmed.is_empty() {
                            entry.1 = Some(SmolStr::new(trimmed));
                        }
                    }
                }
                for &post_id in post_ids {
                    if let Some((body_opt, quote_body)) = grouped.remove(&post_id)
                        && (body_opt.is_some() || quote_body.is_some())
                    {
                        self.failed[li].remove(&post_id);
                        self.insert_lru(
                            li,
                            post_id,
                            TranslatedPost {
                                body: body_opt.unwrap_or_default(),
                                quote_body,
                            },
                        );
                    } else {
                        self.insert_failed(
                            li,
                            post_id,
                            SmolStr::new_static("missing translation output"),
                        );
                    }
                }
            }
            Err(err) => {
                for &post_id in post_ids {
                    self.insert_failed(li, post_id, err.clone());
                }
            }
        }
        self.revision = self.revision.wrapping_add(1).max(1);
        true
    }

    pub fn cancel_in_flight(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.pending[0].clear();
        self.pending[1].clear();
        self.manual_queue.clear();
        self.auto_queue.clear();
    }

    pub fn invalidate_generation(&mut self) {
        self.cancel_in_flight();
        self.failed[0].clear();
        self.failed[1].clear();
    }

    pub fn clear(&mut self) {
        self.invalidate_generation();
        self.cache[0].clear();
        self.cache[1].clear();
        self.show_original.clear();
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub fn export_warm(&self) -> (Vec<(u64, Locale, TranslatedPost)>, Vec<u64>) {
        let mut entries = Vec::with_capacity(self.cache_len());
        for (li, bucket) in self.cache.iter().enumerate() {
            let locale = index_locale(li);
            for (&post_id, slot) in bucket {
                entries.push((post_id, locale, slot.value.clone()));
            }
        }
        let orig = self.show_original.iter().copied().collect();
        (entries, orig)
    }

    pub fn restore_warm(
        &mut self,
        entries: Vec<(u64, Locale, TranslatedPost)>,
        show_original: Vec<u64>,
    ) {
        for (post_id, locale, value) in entries {
            self.insert_lru(locale_index(locale), post_id, value);
        }
        for post_id in show_original {
            self.insert_show_original(post_id);
        }
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    fn insert_lru(&mut self, li: usize, post_id: u64, value: TranslatedPost) {
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let search_haystack_lower = build_translated_haystack(&value);
        if let Some(existing) = self.cache[li].get_mut(&post_id) {
            existing.value = value;
            existing.search_haystack_lower = search_haystack_lower;
            existing.last_used_seq = seq;
            return;
        }
        if self.cache_len() >= MAX_TRANSLATION_CACHE {
            let mut evict: Option<(usize, u64, u64)> = None;
            for (bucket, bucket_map) in self.cache.iter().enumerate() {
                for (&k, slot) in bucket_map {
                    if evict
                        .as_ref()
                        .is_none_or(|(_, _, best_seq)| slot.last_used_seq < *best_seq)
                    {
                        evict = Some((bucket, k, slot.last_used_seq));
                    }
                }
            }
            if let Some((bucket, evict_key, _)) = evict {
                self.cache[bucket].remove(&evict_key);
            }
        }
        self.cache[li].insert(
            post_id,
            CacheSlot {
                value,
                search_haystack_lower,
                last_used_seq: seq,
            },
        );
    }
}
