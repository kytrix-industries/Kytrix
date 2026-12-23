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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranslatedNews {
    pub title: Option<SmolStr>,
    pub content: SmolStr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum TranslationEntryState {
    #[default]
    Idle,
    Pending,
    Ready(TranslatedNews),
    Failed(SmolStr),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TranslationEntryRef<'a> {
    Idle,
    Pending,
    Ready(&'a TranslatedNews),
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
    pub wire_ids: Vec<SmolStr>,
    pub payload: Vec<(SmolStr, String)>,
}

#[derive(Clone, Debug)]
struct CacheSlot {
    value: TranslatedNews,
    search_haystack_lower: SmolStr,
    last_used_seq: u64,
}

fn build_translated_haystack(value: &TranslatedNews) -> SmolStr {
    let cap = value.title.as_ref().map_or(0, |t| t.len() + 1) + value.content.len();
    let mut hay = String::with_capacity(cap);
    if let Some(title) = &value.title {
        push_folded_lowercase(&mut hay, title.as_str());
        hay.push(' ');
    }
    push_folded_lowercase(&mut hay, value.content.as_str());
    SmolStr::new(hay)
}

pub struct NewsTranslationController {
    cache: [AHashMap<SmolStr, CacheSlot>; 2],
    use_seq: u64,
    pending: [AHashSet<SmolStr>; 2],
    failed: [AHashMap<SmolStr, SmolStr>; 2],
    show_original: AHashSet<SmolStr>,
    manual_queue: VecDeque<SmolStr>,
    auto_queue: VecDeque<SmolStr>,
    generation: u64,
}

impl Default for NewsTranslationController {
    fn default() -> Self {
        Self::new()
    }
}

impl NewsTranslationController {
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
        }
    }

    pub const fn generation(&self) -> u64 {
        self.generation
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

    pub fn has_any_state_for_locale(&self, locale: Locale) -> bool {
        let li = locale_index(locale);
        !self.cache[li].is_empty() || !self.pending[li].is_empty() || !self.failed[li].is_empty()
    }

    pub fn peek_state(&self, wire_id: &str, locale: Locale) -> TranslationEntryRef<'_> {
        let li = locale_index(locale);
        if let Some(slot) = self.cache[li].get(wire_id) {
            return TranslationEntryRef::Ready(&slot.value);
        }
        if self.pending[li].contains(wire_id) {
            return TranslationEntryRef::Pending;
        }
        if let Some(err) = self.failed[li].get(wire_id) {
            return TranslationEntryRef::Failed(err.as_str());
        }
        TranslationEntryRef::Idle
    }

    pub fn state_for(&self, wire_id: &str, locale: Locale) -> TranslationEntryState {
        self.peek_state(wire_id, locale).to_owned_state()
    }

    pub fn peek_translated(&self, wire_id: &str, locale: Locale) -> Option<&TranslatedNews> {
        let li = locale_index(locale);
        self.cache[li].get(wire_id).map(|slot| &slot.value)
    }

    pub fn peek_search_haystack(&self, wire_id: &str, locale: Locale) -> Option<&str> {
        let li = locale_index(locale);
        self.cache[li]
            .get(wire_id)
            .map(|slot| slot.search_haystack_lower.as_str())
    }

    pub fn translated_for(&mut self, wire_id: &str, locale: Locale) -> Option<&TranslatedNews> {
        let li = locale_index(locale);
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let slot = self.cache[li].get_mut(wire_id)?;
        slot.last_used_seq = seq;
        Some(&slot.value)
    }

    pub fn is_showing_original(&self, wire_id: &str) -> bool {
        self.show_original.contains(wire_id)
    }

    pub fn toggle_show_original(&mut self, wire_id: &str) -> bool {
        if self.show_original.remove(wire_id) {
            false
        } else {
            self.insert_show_original(SmolStr::new(wire_id));
            true
        }
    }

    pub fn set_show_original(&mut self, wire_id: &str, show_original: bool) {
        if show_original {
            self.insert_show_original(SmolStr::new(wire_id));
        } else {
            self.show_original.remove(wire_id);
        }
    }

    fn insert_show_original(&mut self, wire_id: SmolStr) {
        if self.show_original.len() >= MAX_TRACKED_AUX_ENTRIES
            && !self.show_original.contains(wire_id.as_str())
            && let Some(drop_key) = self.show_original.iter().next().cloned()
        {
            self.show_original.remove(&drop_key);
        }
        self.show_original.insert(wire_id);
    }

    fn insert_failed(&mut self, li: usize, wire_id: SmolStr, reason: SmolStr) {
        if self.failed_len() >= MAX_TRACKED_AUX_ENTRIES
            && !self.failed[li].contains_key(wire_id.as_str())
        {
            if let Some(drop_key) = self.failed[li].keys().next().cloned() {
                self.failed[li].remove(&drop_key);
            } else {
                let other = 1 - li;
                if let Some(drop_key) = self.failed[other].keys().next().cloned() {
                    self.failed[other].remove(&drop_key);
                }
            }
        }
        self.failed[li].insert(wire_id, reason);
    }

    pub fn prune_evicted(&mut self, evicted_wire_ids: &[SmolStr]) {
        if evicted_wire_ids.is_empty() {
            return;
        }
        for wire_id in evicted_wire_ids {
            let id = wire_id.as_str();
            self.show_original.remove(id);
            for li in 0..2 {
                self.failed[li].remove(id);
                self.pending[li].remove(id);
            }
        }
        if !self.manual_queue.is_empty() || !self.auto_queue.is_empty() {
            let evicted_set: AHashSet<&str> =
                evicted_wire_ids.iter().map(SmolStr::as_str).collect();
            self.manual_queue
                .retain(|id| !evicted_set.contains(id.as_str()));
            self.auto_queue
                .retain(|id| !evicted_set.contains(id.as_str()));
        }
    }

    pub fn retain_live(&mut self, mut is_live: impl FnMut(&str) -> bool) {
        self.show_original.retain(|id| is_live(id.as_str()));
        for li in 0..2 {
            self.failed[li].retain(|id, _| is_live(id.as_str()));
            self.pending[li].retain(|id| is_live(id.as_str()));
        }
        self.manual_queue.retain(|id| is_live(id.as_str()));
        self.auto_queue.retain(|id| is_live(id.as_str()));
    }

    pub fn enqueue_manual(&mut self, wire_id: SmolStr, locale: Locale) {
        let li = locale_index(locale);
        self.failed[li].remove(wire_id.as_str());
        self.show_original.remove(wire_id.as_str());
        if self.cache[li].contains_key(wire_id.as_str())
            || self.pending[li].contains(wire_id.as_str())
        {
            return;
        }
        if !self.manual_queue.iter().any(|id| id == &wire_id) {
            self.manual_queue.push_back(wire_id);
        }
    }

    pub fn enqueue_auto(&mut self, wire_id: SmolStr, needs_translation: bool, locale: Locale) {
        if !needs_translation {
            return;
        }
        let li = locale_index(locale);
        if self.cache[li].contains_key(wire_id.as_str())
            || self.pending[li].contains(wire_id.as_str())
            || self.failed[li].contains_key(wire_id.as_str())
        {
            return;
        }
        if self.manual_queue.iter().any(|id| id == &wire_id)
            || self.auto_queue.iter().any(|id| id == &wire_id)
        {
            return;
        }
        self.auto_queue.push_back(wire_id);
    }

    pub fn retain_auto_queue(&mut self, keep: &AHashSet<SmolStr>) {
        self.auto_queue.retain(|id| keep.contains(id));
    }

    pub fn take_next_batch(
        &mut self,
        locale: Locale,
        lookup: impl Fn(&str) -> Option<(Option<SmolStr>, SmolStr)>,
    ) -> Option<TranslationBatchRequest> {
        let li = locale_index(locale);
        let mut wire_ids = Vec::with_capacity(TRANSLATION_BATCH_SIZE);
        let mut payload = Vec::with_capacity(TRANSLATION_BATCH_SIZE * 2);

        while wire_ids.len() < TRANSLATION_BATCH_SIZE {
            let next_id = self
                .manual_queue
                .pop_front()
                .or_else(|| self.auto_queue.pop_front());
            let Some(wire_id) = next_id else {
                break;
            };
            if self.cache[li].contains_key(wire_id.as_str())
                || self.pending[li].contains(wire_id.as_str())
            {
                continue;
            }
            let Some((title, content)) = lookup(wire_id.as_str()) else {
                continue;
            };
            self.pending[li].insert(wire_id.clone());
            if let Some(title_text) = title
                && !title_text.trim().is_empty()
            {
                payload.push((
                    format_smolstr!("{wire_id}:t"),
                    title_text.as_str().to_owned(),
                ));
            }
            payload.push((format_smolstr!("{wire_id}:c"), content.as_str().to_owned()));
            wire_ids.push(wire_id);
        }

        if wire_ids.is_empty() {
            return None;
        }

        Some(TranslationBatchRequest {
            generation: self.generation,
            target_locale: locale,
            wire_ids,
            payload,
        })
    }

    pub fn apply_batch_result(
        &mut self,
        generation: u64,
        locale: Locale,
        wire_ids: &[SmolStr],
        result: Result<Vec<(SmolStr, String)>, SmolStr>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let li = locale_index(locale);
        for wire_id in wire_ids {
            self.pending[li].remove(wire_id.as_str());
        }

        match result {
            Ok(pairs) => {
                let mut grouped: AHashMap<SmolStr, (Option<SmolStr>, Option<SmolStr>)> =
                    AHashMap::with_capacity(wire_ids.len());
                for (tag, translated) in pairs {
                    if let Some(wire_id) = tag.strip_suffix(":t") {
                        let entry = grouped.entry(SmolStr::new(wire_id)).or_default();
                        let trimmed = translated.trim();
                        if !trimmed.is_empty() {
                            entry.0 = Some(SmolStr::new(trimmed));
                        }
                    } else if let Some(wire_id) = tag.strip_suffix(":c") {
                        let entry = grouped.entry(SmolStr::new(wire_id)).or_default();
                        entry.1 = Some(SmolStr::new(translated.trim()));
                    }
                }
                for wire_id in wire_ids {
                    if let Some((title, Some(content))) = grouped.remove(wire_id) {
                        self.failed[li].remove(wire_id.as_str());
                        self.insert_lru(li, wire_id.clone(), TranslatedNews { title, content });
                    } else {
                        self.insert_failed(
                            li,
                            wire_id.clone(),
                            SmolStr::new_static("missing translation output"),
                        );
                    }
                }
            }
            Err(err) => {
                for wire_id in wire_ids {
                    self.insert_failed(li, wire_id.clone(), err.clone());
                }
            }
        }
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
    }

    fn insert_lru(&mut self, li: usize, wire_id: SmolStr, value: TranslatedNews) {
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let search_haystack_lower = build_translated_haystack(&value);
        if let Some(existing) = self.cache[li].get_mut(wire_id.as_str()) {
            existing.value = value;
            existing.search_haystack_lower = search_haystack_lower;
            existing.last_used_seq = seq;
            return;
        }
        if self.cache_len() >= MAX_TRANSLATION_CACHE {
            let mut evict: Option<(usize, SmolStr, u64)> = None;
            for (bucket, bucket_map) in self.cache.iter().enumerate() {
                for (k, slot) in bucket_map {
                    if evict
                        .as_ref()
                        .is_none_or(|(_, _, best_seq)| slot.last_used_seq < *best_seq)
                    {
                        evict = Some((bucket, k.clone(), slot.last_used_seq));
                    }
                }
            }
            if let Some((bucket, evict_key, _)) = evict {
                self.cache[bucket].remove(&evict_key);
            }
        }
        self.cache[li].insert(
            wire_id,
            CacheSlot {
                value,
                search_haystack_lower,
                last_used_seq: seq,
            },
        );
    }
}
