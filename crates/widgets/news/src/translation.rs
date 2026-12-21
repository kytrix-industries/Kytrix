use std::collections::VecDeque;

use ahash::{AHashMap, AHashSet};
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};

pub const MAX_TRANSLATION_CACHE: usize = 512;
pub const TRANSLATION_BATCH_SIZE: usize = 4;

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
    last_used_seq: u64,
}

pub struct NewsTranslationController {
    cache: AHashMap<(SmolStr, Locale), CacheSlot>,
    use_seq: u64,
    pending: AHashSet<(SmolStr, Locale)>,
    failed: AHashMap<(SmolStr, Locale), SmolStr>,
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
            cache: AHashMap::new(),
            use_seq: 0,
            pending: AHashSet::new(),
            failed: AHashMap::new(),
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
        self.cache.len()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn manual_queue_len(&self) -> usize {
        self.manual_queue.len()
    }

    pub fn auto_queue_len(&self) -> usize {
        self.auto_queue.len()
    }

    pub fn state_for(&self, wire_id: &str, locale: Locale) -> TranslationEntryState {
        let key = (SmolStr::new(wire_id), locale);
        if let Some(slot) = self.cache.get(&key) {
            return TranslationEntryState::Ready(slot.value.clone());
        }
        if self.pending.contains(&key) {
            return TranslationEntryState::Pending;
        }
        if let Some(err) = self.failed.get(&key) {
            return TranslationEntryState::Failed(err.clone());
        }
        TranslationEntryState::Idle
    }

    pub fn peek_translated(&self, wire_id: &str, locale: Locale) -> Option<&TranslatedNews> {
        let key = (SmolStr::new(wire_id), locale);
        self.cache.get(&key).map(|slot| &slot.value)
    }

    pub fn translated_for(&mut self, wire_id: &str, locale: Locale) -> Option<&TranslatedNews> {
        let key = (SmolStr::new(wire_id), locale);
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let slot = self.cache.get_mut(&key)?;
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
            self.show_original.insert(SmolStr::new(wire_id));
            true
        }
    }

    pub fn set_show_original(&mut self, wire_id: &str, show_original: bool) {
        if show_original {
            self.show_original.insert(SmolStr::new(wire_id));
        } else {
            self.show_original.remove(wire_id);
        }
    }

    pub fn enqueue_manual(&mut self, wire_id: SmolStr, locale: Locale) {
        let key = (wire_id.clone(), locale);
        self.failed.remove(&key);
        self.show_original.remove(wire_id.as_str());
        if self.cache.contains_key(&key) || self.pending.contains(&key) {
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
        let key = (wire_id.clone(), locale);
        if self.cache.contains_key(&key)
            || self.pending.contains(&key)
            || self.failed.contains_key(&key)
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
            let key = (wire_id.clone(), locale);
            if self.cache.contains_key(&key) || self.pending.contains(&key) {
                continue;
            }
            let Some((title, content)) = lookup(wire_id.as_str()) else {
                continue;
            };
            self.pending.insert(key);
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
        for wire_id in wire_ids {
            self.pending.remove(&(wire_id.clone(), locale));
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
                    let key = (wire_id.clone(), locale);
                    if let Some((title, Some(content))) = grouped.remove(wire_id) {
                        self.failed.remove(&key);
                        self.insert_lru(key, TranslatedNews { title, content });
                    } else {
                        self.failed
                            .insert(key, SmolStr::new_static("missing translation output"));
                    }
                }
            }
            Err(err) => {
                for wire_id in wire_ids {
                    self.failed.insert((wire_id.clone(), locale), err.clone());
                }
            }
        }
        true
    }

    pub fn invalidate_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.pending.clear();
        self.failed.clear();
        self.manual_queue.clear();
        self.auto_queue.clear();
    }

    pub fn clear(&mut self) {
        self.invalidate_generation();
        self.cache.clear();
        self.show_original.clear();
    }

    fn insert_lru(&mut self, key: (SmolStr, Locale), value: TranslatedNews) {
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        if let Some(existing) = self.cache.get_mut(&key) {
            existing.value = value;
            existing.last_used_seq = seq;
            return;
        }
        if self.cache.len() >= MAX_TRANSLATION_CACHE
            && let Some(evict_key) = self
                .cache
                .iter()
                .min_by_key(|(_, slot)| slot.last_used_seq)
                .map(|(k, _)| k.clone())
        {
            self.cache.remove(&evict_key);
        }
        self.cache.insert(
            key,
            CacheSlot {
                value,
                last_used_seq: seq,
            },
        );
    }
}
