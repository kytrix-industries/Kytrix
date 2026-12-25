use ahash::AHashMap;
use i18n::locale::Locale;
use smol_str::SmolStr;

pub const TRANSLATION_CACHE_CAPACITY: usize = 512;

pub const fn target_language_for_locale(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => "zh",
        Locale::En => "en",
    }
}

pub fn needs_translation_en_zh(text: &str) -> (bool, bool) {
    if text.is_ascii() {
        for token in text.split_whitespace() {
            if is_non_natural_token_ascii(token) {
                continue;
            }
            if token.bytes().any(|b| b.is_ascii_alphabetic()) {
                return (false, true);
            }
        }
        return (false, false);
    }

    let mut han_count = 0usize;
    let mut kana_hangul_count = 0usize;
    let mut latin_count = 0usize;
    let mut other_alpha_count = 0usize;

    for token in text.split_whitespace() {
        if is_non_natural_token(token) {
            continue;
        }
        for ch in token.chars() {
            if is_han_char(ch) {
                han_count += 1;
            } else if is_kana_or_hangul(ch) {
                kana_hangul_count += 1;
            } else if is_latin_letter(ch) {
                latin_count += 1;
            } else if ch.is_alphabetic() {
                other_alpha_count += 1;
            }
        }
    }

    let total_alpha = han_count + kana_hangul_count + latin_count + other_alpha_count;
    if total_alpha == 0 {
        return (false, false);
    }

    let needs_zh =
        kana_hangul_count > 0 || other_alpha_count > 0 || han_count * 10 < total_alpha * 6;
    let needs_en =
        !(han_count == 0 && kana_hangul_count == 0 && other_alpha_count == 0 && latin_count > 0);
    (needs_en, needs_zh)
}

pub fn needs_translation(text: &str, target_lang: &str) -> bool {
    let (needs_en, needs_zh) = needs_translation_en_zh(text);
    if target_lang.eq_ignore_ascii_case("zh") || target_lang.starts_with("zh-") {
        needs_zh
    } else {
        needs_en
    }
}

fn is_non_natural_token_ascii(token: &str) -> bool {
    let bytes = token.as_bytes();
    let is_trim = |b: u8| !b.is_ascii_alphanumeric() && b != b'@' && b != b'#' && b != b'$';
    let mut start = 0usize;
    while start < bytes.len() && is_trim(bytes[start]) {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && is_trim(bytes[end - 1]) {
        end -= 1;
    }
    if start >= end {
        return true;
    }
    matches!(bytes[start], b'@' | b'#' | b'$') || token[start..end].contains("://")
}

fn is_non_natural_token(token: &str) -> bool {
    let trimmed =
        token.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '@' && ch != '#' && ch != '$');
    trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.contains("://")
        || trimmed.starts_with('@')
        || trimmed.starts_with('#')
        || trimmed.starts_with('$')
}

const fn is_han_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
    )
}

const fn is_kana_or_hangul(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{1100}'..='\u{11FF}'
            | '\u{AC00}'..='\u{D7AF}'
    )
}

const fn is_latin_letter(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch, '\u{00C0}'..='\u{024F}')
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TranslationStatus {
    Loading,
    Ready {
        main: SmolStr,
        quote: Option<SmolStr>,
    },
    Failed(SmolStr),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranslationEntry {
    pub status: TranslationStatus,
    pub collapsed: bool,
    pub revision: u32,
}

#[derive(Clone, Debug)]
struct CachedSlot {
    entry: TranslationEntry,
    last_used_seq: u64,
}

#[derive(Clone, Debug)]
pub struct TranslationCache {
    capacity: usize,
    current_target_lang: SmolStr,
    entries: AHashMap<(u64, SmolStr), CachedSlot>,
    access_seq: u64,
    next_revision: u32,
}

impl Default for TranslationCache {
    fn default() -> Self {
        Self::new(TRANSLATION_CACHE_CAPACITY, "en")
    }
}

impl TranslationCache {
    pub fn new(capacity: usize, initial_target_lang: &str) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            current_target_lang: SmolStr::new(initial_target_lang),
            entries: AHashMap::with_capacity(cap.min(512)),
            access_seq: 0,
            next_revision: 1,
        }
    }

    fn next_rev(&mut self) -> u32 {
        let rev = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        rev
    }

    pub fn current_target_lang(&self) -> &str {
        self.current_target_lang.as_str()
    }

    pub fn set_current_target_lang(&mut self, lang: &str) -> bool {
        if self.current_target_lang.as_str() == lang {
            return false;
        }
        self.current_target_lang = SmolStr::new(lang);
        true
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.access_seq = 0;
    }

    pub fn peek(&self, tweet_id: u64, target_lang: &str) -> Option<&TranslationEntry> {
        if self.entries.is_empty() {
            return None;
        }
        self.entries
            .get(&(tweet_id, SmolStr::new(target_lang)))
            .map(|slot| &slot.entry)
    }

    pub fn peek_current(&self, tweet_id: u64) -> Option<&TranslationEntry> {
        self.peek(tweet_id, self.current_target_lang.as_str())
    }

    pub fn get(&mut self, tweet_id: u64, target_lang: &str) -> Option<&TranslationEntry> {
        let key = (tweet_id, SmolStr::new(target_lang));
        self.access_seq = self.access_seq.wrapping_add(1);
        let seq = self.access_seq;
        let slot = self.entries.get_mut(&key)?;
        slot.last_used_seq = seq;
        Some(&slot.entry)
    }

    pub fn mark_loading(&mut self, tweet_id: u64, target_lang: &str) -> bool {
        let key = (tweet_id, SmolStr::new(target_lang));
        if self
            .entries
            .get(&key)
            .is_some_and(|existing| matches!(existing.entry.status, TranslationStatus::Loading))
        {
            return false;
        }
        let rev = self.next_rev();
        if let Some(existing) = self.entries.get_mut(&key) {
            self.access_seq = self.access_seq.wrapping_add(1);
            existing.last_used_seq = self.access_seq;
            existing.entry.status = TranslationStatus::Loading;
            existing.entry.collapsed = false;
            existing.entry.revision = rev;
            return target_lang == self.current_target_lang.as_str();
        }
        self.insert_entry(
            key,
            TranslationEntry {
                status: TranslationStatus::Loading,
                collapsed: false,
                revision: rev,
            },
        );
        target_lang == self.current_target_lang.as_str()
    }

    pub fn finish_ready(
        &mut self,
        tweet_id: u64,
        request_lang: &str,
        main: SmolStr,
        quote: Option<SmolStr>,
    ) -> bool {
        let key = (tweet_id, SmolStr::new(request_lang));
        self.upsert_status(key, TranslationStatus::Ready { main, quote });
        request_lang == self.current_target_lang.as_str()
    }

    pub fn finish_failed(&mut self, tweet_id: u64, request_lang: &str, reason: SmolStr) -> bool {
        let key = (tweet_id, SmolStr::new(request_lang));
        self.upsert_status(key, TranslationStatus::Failed(reason));
        request_lang == self.current_target_lang.as_str()
    }

    pub fn clear_loading(&mut self, tweet_id: u64, request_lang: &str) -> bool {
        let key = (tweet_id, SmolStr::new(request_lang));
        let is_loading = self
            .entries
            .get(&key)
            .is_some_and(|slot| matches!(slot.entry.status, TranslationStatus::Loading));
        if !is_loading {
            return false;
        }
        self.entries.remove(&key);
        request_lang == self.current_target_lang.as_str()
    }

    pub fn invalidate_post(&mut self, tweet_id: u64) -> bool {
        let cur_hit = self
            .entries
            .contains_key(&(tweet_id, self.current_target_lang.clone()));
        self.entries.retain(|(id, _), _| *id != tweet_id);
        cur_hit
    }

    pub fn toggle_collapsed(&mut self, tweet_id: u64) -> bool {
        let key = (tweet_id, self.current_target_lang.clone());
        let is_ready = self
            .entries
            .get(&key)
            .is_some_and(|slot| matches!(slot.entry.status, TranslationStatus::Ready { .. }));
        if !is_ready {
            return false;
        }
        let rev = self.next_rev();
        let Some(slot) = self.entries.get_mut(&key) else {
            return false;
        };
        self.access_seq = self.access_seq.wrapping_add(1);
        slot.last_used_seq = self.access_seq;
        slot.entry.collapsed = !slot.entry.collapsed;
        slot.entry.revision = rev;
        true
    }

    fn upsert_status(&mut self, key: (u64, SmolStr), status: TranslationStatus) {
        let rev = self.next_rev();
        if let Some(existing) = self.entries.get_mut(&key) {
            self.access_seq = self.access_seq.wrapping_add(1);
            existing.last_used_seq = self.access_seq;
            existing.entry.status = status;
            existing.entry.collapsed = false;
            existing.entry.revision = rev;
            return;
        }
        self.insert_entry(
            key,
            TranslationEntry {
                status,
                collapsed: false,
                revision: rev,
            },
        );
    }

    fn insert_entry(&mut self, key: (u64, SmolStr), entry: TranslationEntry) {
        if !self.entries.contains_key(&key)
            && self.entries.len() >= self.capacity
            && let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, slot)| slot.last_used_seq)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&evict_key);
        }
        self.access_seq = self.access_seq.wrapping_add(1);
        self.entries.insert(
            key,
            CachedSlot {
                entry,
                last_used_seq: self.access_seq,
            },
        );
    }
}
