use i18n::locale::Locale;
use kytrix_model::domains::NewsSource;
use smallvec::SmallVec;
use smol_str::SmolStr;
use ui::{
    color::Color,
    text::shaper::TextSpan,
    theme::{TextRole, Theme},
};

use crate::config::{
    MAX_EXCLUDED_KEYWORDS, MAX_KEYWORD_LEN, MAX_WATCH_KEYWORDS, NewsConfig, NewsViewMode,
};

pub const MAX_EXTRACTED_URLS: usize = 6;

const fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2A6DF}'
    )
}

const fn is_latin_letter(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch, '\u{00C0}'..='\u{024F}')
}

fn is_valid_url_candidate(candidate: &str) -> bool {
    let rest = candidate
        .strip_prefix("https://")
        .or_else(|| candidate.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    if rest.len() < 3 || rest.starts_with('/') || rest.starts_with('.') || rest.starts_with('?') {
        return false;
    }
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..host_end];
    !host.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
}

fn clean_url_candidate(raw: &str) -> Option<&str> {
    let trimmed = raw.trim_start_matches(['(', '[', '<', '"', '\'']);
    let candidate =
        trimmed.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '"', '\'']);
    is_valid_url_candidate(candidate).then_some(candidate)
}

pub fn extract_all_urls(primary_url: Option<&str>, content: &str) -> SmallVec<[SmolStr; 2]> {
    let mut urls: SmallVec<[SmolStr; 2]> = SmallVec::new();
    if let Some(primary) = primary_url
        && let Some(clean) = clean_url_candidate(primary.trim())
    {
        urls.push(SmolStr::new(clean));
    }

    let mut cursor = 0usize;
    let bytes = content.as_bytes();
    while cursor < content.len() && urls.len() < MAX_EXTRACTED_URLS {
        let Some(rel) = content[cursor..].find("http") else {
            break;
        };
        let start = cursor + rel;
        let slice = &content[start..];
        let is_http = slice.starts_with("http://") || slice.starts_with("https://");
        if !is_http {
            cursor = start + 4;
            continue;
        }
        let mut end = start;
        while end < bytes.len() {
            let b = bytes[end];
            if b.is_ascii_whitespace()
                || b.is_ascii_control()
                || matches!(b, b'<' | b'>' | b'"' | b'\'' | b'[' | b']' | b'{' | b'}')
            {
                break;
            }
            end += 1;
        }
        let token = &content[start..end];
        if let Some(clean) = clean_url_candidate(token)
            && !urls.iter().any(|existing| existing.as_str() == clean)
        {
            urls.push(SmolStr::new(clean));
        }
        cursor = end.max(start + 4);
    }

    urls
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ByteMask([u64; 4]);

impl ByteMask {
    const EMPTY: Self = Self([0; 4]);

    fn insert(&mut self, byte: u8) {
        let word = usize::from(byte >> 6);
        let bit = u32::from(byte & 63);
        self.0[word] |= 1u64 << bit;
    }

    const fn contains(self, byte: u8) -> bool {
        let word = (byte >> 6) as usize;
        let bit = (byte & 63) as u32;
        (self.0[word] & (1u64 << bit)) != 0
    }

    const fn intersects(self, other: Self) -> bool {
        (self.0[0] & other.0[0]) != 0
            || (self.0[1] & other.0[1]) != 0
            || (self.0[2] & other.0[2]) != 0
            || (self.0[3] & other.0[3]) != 0
    }

    fn from_bytes(bytes: &[u8]) -> Self {
        let mut mask = Self::EMPTY;
        for &b in bytes {
            mask.insert(b);
        }
        mask
    }
}

fn sanitize_rule_list(raw: &[SmolStr], max_items: usize) -> (Vec<SmolStr>, ByteMask) {
    let mut out = Vec::with_capacity(raw.len().min(max_items));
    let mut mask = ByteMask::EMPTY;
    for entry in raw {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lowered = fold_lowercase(trimmed);
        let end = lowered
            .char_indices()
            .nth(MAX_KEYWORD_LEN)
            .map_or(lowered.len(), |(idx, _)| idx);
        let bounded = lowered[..end].trim();
        if bounded.is_empty()
            || out
                .iter()
                .any(|existing: &SmolStr| existing.as_str() == bounded)
        {
            continue;
        }
        mask.insert(bounded.as_bytes()[0]);
        out.push(SmolStr::new(bounded));
        if out.len() >= max_items {
            break;
        }
    }
    (out, mask)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CompiledKeywordRules {
    watch: Vec<SmolStr>,
    excluded: Vec<SmolStr>,
    watch_first_bytes: ByteMask,
    excluded_first_bytes: ByteMask,
}

impl CompiledKeywordRules {
    pub fn compile(watch_keywords: &[SmolStr], excluded_keywords: &[SmolStr]) -> Self {
        let (watch, watch_first_bytes) = sanitize_rule_list(watch_keywords, MAX_WATCH_KEYWORDS);
        let (excluded, excluded_first_bytes) =
            sanitize_rule_list(excluded_keywords, MAX_EXCLUDED_KEYWORDS);
        Self {
            watch,
            excluded,
            watch_first_bytes,
            excluded_first_bytes,
        }
    }

    pub fn from_config(config: &NewsConfig) -> Self {
        Self::compile(&config.watch_keywords, &config.excluded_keywords)
    }

    pub fn watch_keywords(&self) -> &[SmolStr] {
        &self.watch
    }

    pub fn excluded_keywords(&self) -> &[SmolStr] {
        &self.excluded
    }

    pub fn is_excluded(&self, title_and_body_lower: &str) -> bool {
        if self.excluded.is_empty() || title_and_body_lower.is_empty() {
            return false;
        }
        let hay_mask = ByteMask::from_bytes(title_and_body_lower.as_bytes());
        if !hay_mask.intersects(self.excluded_first_bytes) {
            return false;
        }
        for kw in &self.excluded {
            if hay_mask.contains(kw.as_bytes()[0]) && title_and_body_lower.contains(kw.as_str()) {
                return true;
            }
        }
        false
    }

    pub fn matched_watch_keywords(&self, title_and_body_lower: &str) -> SmallVec<[SmolStr; 3]> {
        let mut matched = SmallVec::new();
        if self.watch.is_empty() || title_and_body_lower.is_empty() {
            return matched;
        }
        let hay_mask = ByteMask::from_bytes(title_and_body_lower.as_bytes());
        if !hay_mask.intersects(self.watch_first_bytes) {
            return matched;
        }
        for kw in &self.watch {
            if hay_mask.contains(kw.as_bytes()[0]) && title_and_body_lower.contains(kw.as_str()) {
                matched.push(kw.clone());
            }
        }
        matched
    }
}

fn contains_ascii_ci_word(text: &str, needle_lower: &[u8], require_right_boundary: bool) -> bool {
    let bytes = text.as_bytes();
    let n = needle_lower.len();
    if bytes.len() < n {
        return false;
    }
    let mut i = 0usize;
    while i + n <= bytes.len() {
        let left_ok = i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'-');
        if left_ok
            && bytes[i..i + n]
                .iter()
                .zip(needle_lower.iter())
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            let right_ok = !require_right_boundary
                || i + n == bytes.len()
                || (!bytes[i + n].is_ascii_alphanumeric() && bytes[i + n] != b'-');
            if right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn has_breaking_text_marker(text: &str) -> bool {
    contains_ascii_ci_word(text, b"breaking", true)
        || contains_ascii_ci_word(text, b"urgent", true)
        || contains_ascii_ci_word(text, b"just in", true)
        || contains_ascii_ci_word(text, b"alert:", false)
}

pub fn detect_breaking_marker(title: Option<&str>, body: &str, source: NewsSource) -> bool {
    if source == NewsSource::FinancialJuice
        && (title.is_some_and(|t| t.trim_start().starts_with('*'))
            || body.trim_start().starts_with('*'))
    {
        return true;
    }
    title.is_some_and(has_breaking_text_marker) || has_breaking_text_marker(body)
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn fnv1a_bytes(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DedupFingerprint {
    pub exact_norm_hash: u64,
    pub simhash: u64,
    pub top_tokens: [u64; 16],
    pub token_len: u8,
}

struct FingerprintBuilder {
    exact_hash: u64,
    has_norm_bytes: bool,
    simhash_acc: [i16; 64],
    top_tokens: [u64; 16],
    token_len: u8,
    prev_word_hash: u64,
    prev_cjk: char,
    word_buf: [u8; 64],
    word_len: usize,
}

impl FingerprintBuilder {
    fn new() -> Self {
        Self {
            exact_hash: FNV_OFFSET,
            has_norm_bytes: false,
            simhash_acc: [0; 64],
            top_tokens: [u64::MAX; 16],
            token_len: 0,
            prev_word_hash: 0,
            prev_cjk: '\0',
            word_buf: [0; 64],
            word_len: 0,
        }
    }

    fn emit_token(&mut self, raw_hash: u64) {
        let mixed = splitmix64(raw_hash);
        for (bit, acc) in self.simhash_acc.iter_mut().enumerate() {
            let b = ((mixed >> bit) & 1) as i16;
            *acc = acc.saturating_add((b << 1) - 1);
        }
        let len = usize::from(self.token_len);
        for &existing in &self.top_tokens[..len] {
            if existing == mixed {
                return;
            }
        }
        if len < 16 {
            let pos = self.top_tokens[..len].partition_point(|&v| v < mixed);
            self.top_tokens.copy_within(pos..len, pos + 1);
            self.top_tokens[pos] = mixed;
            self.token_len += 1;
        } else if mixed < self.top_tokens[15] {
            let pos = self.top_tokens[..16].partition_point(|&v| v < mixed);
            self.top_tokens.copy_within(pos..15, pos + 1);
            self.top_tokens[pos] = mixed;
        }
    }

    fn flush_word(&mut self) {
        if self.word_len == 0 {
            return;
        }
        let word = &self.word_buf[..self.word_len];
        let is_noise_marker = matches!(word, b"breaking" | b"urgent" | b"alert");
        if !is_noise_marker {
            if self.has_norm_bytes {
                self.exact_hash = fnv1a_bytes(self.exact_hash, b" ");
            }
            self.exact_hash = fnv1a_bytes(self.exact_hash, word);
            self.has_norm_bytes = true;

            let uni = fnv1a_bytes(FNV_OFFSET, word);
            self.emit_token(uni);
            if self.prev_word_hash != 0 {
                let bi = self.prev_word_hash.rotate_left(19) ^ uni;
                self.emit_token(bi);
            }
            self.prev_word_hash = uni;
        }
        self.word_len = 0;
    }

    fn push_cjk(&mut self, ch: char) {
        self.flush_word();
        let mut buf = [0u8; 4];
        let enc = ch.encode_utf8(&mut buf).as_bytes();
        self.exact_hash = fnv1a_bytes(self.exact_hash, enc);
        self.has_norm_bytes = true;
        if self.prev_cjk != '\0' {
            let mut pbuf = [0u8; 4];
            let penc = self.prev_cjk.encode_utf8(&mut pbuf).as_bytes();
            let h = fnv1a_bytes(fnv1a_bytes(FNV_OFFSET, penc), enc);
            self.emit_token(h);
        } else {
            let h = fnv1a_bytes(FNV_OFFSET, enc);
            self.emit_token(h);
        }
        self.prev_cjk = ch;
    }

    fn feed_slice(&mut self, text: &str) {
        if text.is_ascii() {
            for raw_chunk in text.split_ascii_whitespace() {
                let trimmed = raw_chunk.trim_start_matches(['*', '(', '[', '<', '"', '\'']);
                if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    continue;
                }
                self.prev_cjk = '\0';
                for &b in raw_chunk.as_bytes() {
                    if b.is_ascii_alphanumeric() {
                        if self.word_len < self.word_buf.len() {
                            self.word_buf[self.word_len] = b.to_ascii_lowercase();
                            self.word_len += 1;
                        }
                    } else {
                        self.flush_word();
                    }
                }
                self.flush_word();
            }
            return;
        }
        for raw_chunk in text.split_whitespace() {
            let trimmed = raw_chunk.trim_start_matches(['*', '(', '[', '<', '"', '\'']);
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                continue;
            }
            for ch in raw_chunk.chars() {
                if is_cjk_char(ch) {
                    self.push_cjk(ch);
                } else if ch.is_ascii_alphanumeric() {
                    self.prev_cjk = '\0';
                    if self.word_len < self.word_buf.len() {
                        self.word_buf[self.word_len] = ch.to_ascii_lowercase() as u8;
                        self.word_len += 1;
                    }
                } else if ch.is_alphanumeric() {
                    self.prev_cjk = '\0';
                    for lc in ch.to_lowercase() {
                        let mut buf = [0u8; 4];
                        let enc = lc.encode_utf8(&mut buf).as_bytes();
                        if self.word_len + enc.len() <= self.word_buf.len() {
                            self.word_buf[self.word_len..self.word_len + enc.len()]
                                .copy_from_slice(enc);
                            self.word_len += enc.len();
                        }
                    }
                } else {
                    self.flush_word();
                    self.prev_cjk = '\0';
                }
            }
            self.flush_word();
        }
    }

    fn finish(mut self) -> DedupFingerprint {
        self.flush_word();
        let mut simhash = 0u64;
        for (bit, &acc) in self.simhash_acc.iter().enumerate() {
            if acc > 0 {
                simhash |= 1u64 << bit;
            }
        }
        DedupFingerprint {
            exact_norm_hash: if self.has_norm_bytes {
                self.exact_hash
            } else {
                0
            },
            simhash,
            top_tokens: self.top_tokens,
            token_len: self.token_len,
        }
    }
}

pub fn compute_fingerprint(title: Option<&str>, content: &str) -> DedupFingerprint {
    let mut builder = FingerprintBuilder::new();
    if let Some(t) = title {
        builder.feed_slice(t);
    }
    builder.feed_slice(content);
    builder.finish()
}

pub fn fingerprints_match(a: &DedupFingerprint, b: &DedupFingerprint) -> bool {
    if a.token_len == 0 || b.token_len == 0 {
        return a.exact_norm_hash != 0 && a.exact_norm_hash == b.exact_norm_hash;
    }
    if a.exact_norm_hash != 0 && a.exact_norm_hash == b.exact_norm_hash {
        return true;
    }
    let len_a = usize::from(a.token_len);
    let len_b = usize::from(b.token_len);
    let min_len = len_a.min(len_b);
    let max_len = len_a.max(len_b);
    if min_len * 2 < max_len {
        return false;
    }
    if (a.simhash ^ b.simhash).count_ones() > 10 {
        return false;
    }
    let slice_a = &a.top_tokens[..len_a];
    let slice_b = &b.top_tokens[..len_b];
    let mut i = 0usize;
    let mut j = 0usize;
    let mut intersection = 0usize;
    while i < slice_a.len() && j < slice_b.len() {
        match slice_a[i].cmp(&slice_b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                intersection += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = len_a + len_b - intersection;
    union > 0 && intersection * 100 >= union * 72
}

fn count_script_classes(text: &str) -> (usize, usize, usize) {
    if text.is_ascii() {
        let mut latin = 0usize;
        for chunk in text.split_ascii_whitespace() {
            let trimmed = chunk.trim_start_matches(['(', '[', '<', '"', '\'']);
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                continue;
            }
            for &b in chunk.as_bytes() {
                if b.is_ascii_alphabetic() {
                    latin += 1;
                }
            }
        }
        return (0, latin, 0);
    }
    let mut cjk = 0usize;
    let mut latin = 0usize;
    let mut other_alpha = 0usize;
    for chunk in text.split_whitespace() {
        let trimmed = chunk.trim_start_matches(['(', '[', '<', '"', '\'']);
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            continue;
        }
        for ch in chunk.chars() {
            if is_cjk_char(ch) {
                cjk += 1;
            } else if is_latin_letter(ch) {
                latin += 1;
            } else if ch.is_alphabetic() {
                other_alpha += 1;
            }
        }
    }
    (cjk, latin, other_alpha)
}

const fn needs_translation_from_counts(
    cjk: usize,
    latin: usize,
    other_alpha: usize,
    ui_locale: Locale,
) -> bool {
    let total = cjk + latin + other_alpha;
    if total == 0 {
        return false;
    }
    match ui_locale {
        Locale::ZhCn => {
            if cjk >= 1 && total <= 3 {
                return false;
            }
            !(cjk >= 2 && cjk * 4 >= total)
        }
        Locale::En => (cjk + other_alpha) * 4 >= total,
    }
}

pub fn text_needs_translation(text: &str, ui_locale: Locale) -> bool {
    let (cjk, latin, other_alpha) = count_script_classes(text);
    needs_translation_from_counts(cjk, latin, other_alpha, ui_locale)
}

pub fn text_translation_flags(title: Option<&str>, content: &str) -> (bool, bool) {
    let (c_cjk, c_lat, c_oth) = count_script_classes(content);
    let mut needs_en = needs_translation_from_counts(c_cjk, c_lat, c_oth, Locale::En);
    let mut needs_zh = needs_translation_from_counts(c_cjk, c_lat, c_oth, Locale::ZhCn);
    if let Some(t) = title
        && (!needs_en || !needs_zh)
    {
        let (t_cjk, t_lat, t_oth) = count_script_classes(t);
        needs_en |= needs_translation_from_counts(t_cjk, t_lat, t_oth, Locale::En);
        needs_zh |= needs_translation_from_counts(t_cjk, t_lat, t_oth, Locale::ZhCn);
    }
    (needs_en, needs_zh)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HighlightKind {
    Search,
    Watch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HighlightSpan {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

fn collect_folded_matches(
    folded: &str,
    orig_starts: &[usize],
    orig_ends: &[usize],
    needle_lower: &str,
    out: &mut Vec<(usize, usize)>,
) {
    if needle_lower.is_empty() || folded.len() < needle_lower.len() {
        return;
    }
    let mut cursor = 0usize;
    while let Some(rel) = folded[cursor..].find(needle_lower) {
        let match_start = cursor + rel;
        let match_end = match_start + needle_lower.len();
        let orig_start = orig_starts[match_start];
        let orig_end = orig_ends[match_end - 1];
        if orig_start < orig_end {
            out.push((orig_start, orig_end));
        }
        let step = folded[match_start..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        cursor = match_start + step;
    }
}

fn merge_intervals(intervals: &mut Vec<(usize, usize)>) {
    if intervals.len() <= 1 {
        return;
    }
    intervals.sort_unstable();
    let mut write = 0usize;
    for read in 1..intervals.len() {
        let (s, e) = intervals[read];
        if s <= intervals[write].1 {
            intervals[write].1 = intervals[write].1.max(e);
        } else {
            write += 1;
            intervals[write] = (s, e);
        }
    }
    intervals.truncate(write + 1);
}

pub(crate) fn push_folded_lowercase(out: &mut String, raw: &str) {
    if raw.is_ascii() {
        out.reserve(raw.len());
        for &b in raw.as_bytes() {
            out.push(b.to_ascii_lowercase() as char);
        }
        return;
    }
    out.reserve(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '\u{0130}' {
            out.push('i');
        } else if ch == '\u{0307}' {
            continue;
        } else {
            for lc in ch.to_lowercase() {
                if lc != '\u{0307}' {
                    out.push(lc);
                }
            }
        }
    }
}

pub(crate) fn fold_lowercase(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_folded_lowercase(&mut out, raw);
    out
}

fn fold_char_into(
    ch: char,
    orig_start: usize,
    orig_end: usize,
    folded: &mut String,
    orig_starts: &mut Vec<usize>,
    orig_ends: &mut Vec<usize>,
) {
    if ch == '\u{0130}' {
        folded.push('i');
        orig_starts.push(orig_start);
        orig_ends.push(orig_end);
        return;
    }
    if ch == '\u{0307}' {
        if let Some(last_end) = orig_ends.last_mut()
            && *last_end == orig_start
        {
            *last_end = orig_end;
        }
        return;
    }
    for lc in ch.to_lowercase() {
        if lc == '\u{0307}' {
            continue;
        }
        folded.push(lc);
        for _ in 0..lc.len_utf8() {
            orig_starts.push(orig_start);
            orig_ends.push(orig_end);
        }
    }
}

fn fold_needle(raw: &str) -> String {
    fold_lowercase(raw.trim())
}

pub fn compute_highlight_ranges(
    text: &str,
    search_needle_lower: &str,
    watch_keywords_lower: &[SmolStr],
) -> Vec<HighlightSpan> {
    let search_clean = fold_needle(search_needle_lower);
    let has_watch = watch_keywords_lower.iter().any(|k| !k.trim().is_empty());
    if text.is_empty() || (search_clean.is_empty() && !has_watch) {
        return Vec::new();
    }

    let mut folded = String::with_capacity(text.len());
    let mut orig_starts = Vec::with_capacity(text.len());
    let mut orig_ends = Vec::with_capacity(text.len());
    for (orig_start, ch) in text.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        fold_char_into(
            ch,
            orig_start,
            orig_end,
            &mut folded,
            &mut orig_starts,
            &mut orig_ends,
        );
    }

    let mut search_ranges = Vec::new();
    if !search_clean.is_empty() {
        collect_folded_matches(
            &folded,
            &orig_starts,
            &orig_ends,
            search_clean.as_str(),
            &mut search_ranges,
        );
        merge_intervals(&mut search_ranges);
    }

    let mut watch_ranges = Vec::new();
    for kw in watch_keywords_lower {
        let kw_lower = fold_needle(kw.as_str());
        if kw_lower.is_empty() {
            continue;
        }
        collect_folded_matches(
            &folded,
            &orig_starts,
            &orig_ends,
            kw_lower.as_str(),
            &mut watch_ranges,
        );
    }
    merge_intervals(&mut watch_ranges);

    let mut spans = Vec::with_capacity(search_ranges.len() + watch_ranges.len());
    for &(s, e) in &search_ranges {
        spans.push(HighlightSpan {
            start: s,
            end: e,
            kind: HighlightKind::Search,
        });
    }

    for (mut ws, we) in watch_ranges {
        for &(ss, se) in &search_ranges {
            if se <= ws {
                continue;
            }
            if ss >= we {
                break;
            }
            if ws < ss {
                spans.push(HighlightSpan {
                    start: ws,
                    end: ss,
                    kind: HighlightKind::Watch,
                });
            }
            ws = ws.max(se);
            if ws >= we {
                break;
            }
        }
        if ws < we {
            spans.push(HighlightSpan {
                start: ws,
                end: we,
                kind: HighlightKind::Watch,
            });
        }
    }

    spans.sort_unstable_by_key(|s| (s.start, s.end));
    spans
}

pub fn build_highlight_spans(
    text: &str,
    search_needle_lower: &str,
    watch_keywords_lower: &[SmolStr],
    search_color: Color,
    watch_color: Color,
) -> Vec<TextSpan> {
    compute_highlight_ranges(text, search_needle_lower, watch_keywords_lower)
        .into_iter()
        .map(|span| TextSpan {
            start: span.start,
            end: span.end,
            color: Some(match span.kind {
                HighlightKind::Search => search_color,
                HighlightKind::Watch => watch_color,
            }),
            font_weight: None,
            font_slant: None,
            underline: None,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RowShapeKey {
    DayHeader,
    Item {
        mode: NewsViewMode,
        title_lines: u8,
        body_lines: u8,
        has_footer: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowShapeSpec {
    pub key: RowShapeKey,
    pub height_px: f32,
}

fn char_width_estimate(ch: char, font_size_px: f32) -> f32 {
    if is_cjk_char(ch) {
        font_size_px * 1.04
    } else if ch.is_ascii_whitespace() {
        font_size_px * 0.30
    } else if ch.is_ascii() {
        font_size_px * 0.58
    } else {
        font_size_px * 0.85
    }
}

fn estimate_wrapped_lines(text: &str, font_size_px: f32, avail_width_px: f32) -> u8 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let width_budget = avail_width_px.max(font_size_px * 4.0);
    let space_w = font_size_px * 0.30;
    let mut lines = 1usize;
    let mut line_w = 0.0_f32;

    for (line_idx, raw_line) in trimmed.split('\n').enumerate() {
        if line_idx > 0 {
            lines += 1;
            line_w = 0.0;
        }
        let mut first_word = true;
        for word in raw_line.split_whitespace() {
            let mut word_w = 0.0_f32;
            for ch in word.chars() {
                word_w += char_width_estimate(ch, font_size_px);
            }
            if !first_word {
                if line_w + space_w + word_w <= width_budget {
                    line_w += space_w + word_w;
                    continue;
                }
                lines += 1;
                line_w = 0.0;
            }
            first_word = false;
            if word_w <= width_budget {
                line_w = word_w;
            } else {
                for ch in word.chars() {
                    let cw = char_width_estimate(ch, font_size_px);
                    if line_w + cw > width_budget && line_w > 0.0 {
                        lines += 1;
                        line_w = cw;
                    } else {
                        line_w += cw;
                    }
                }
            }
        }
    }

    u8::try_from(lines).unwrap_or(u8::MAX)
}

pub fn day_header_shape(theme: &Theme) -> RowShapeSpec {
    RowShapeSpec {
        key: RowShapeKey::DayHeader,
        height_px: theme.chrome.row_height.0,
    }
}

pub fn day_header_shape_for_mode(mode: NewsViewMode, width_px: f32, theme: &Theme) -> RowShapeSpec {
    match mode {
        NewsViewMode::Feed => day_header_shape(theme),
        NewsViewMode::Headlines => RowShapeSpec {
            key: RowShapeKey::DayHeader,
            height_px: estimate_row_shape(
                NewsViewMode::Headlines,
                width_px,
                None,
                "X",
                false,
                theme,
            )
            .height_px,
        },
    }
}

pub fn estimate_row_shape(
    mode: NewsViewMode,
    width_px: f32,
    title: Option<&str>,
    body: &str,
    has_footer: bool,
    theme: &Theme,
) -> RowShapeSpec {
    let title_ts = theme.text_style(TextRole::PanelTitle, theme.palette.text_primary);
    let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
    let meta_ts = theme.text_style(TextRole::Meta, theme.palette.text_secondary);

    let title_lh = title_ts.font_size.0 * title_ts.line_height;
    let body_lh = body_ts.font_size.0 * body_ts.line_height;
    let meta_lh = meta_ts.font_size.0 * meta_ts.line_height;
    let header_h = meta_lh.max(theme.chrome.control_xs.0);

    match mode {
        NewsViewMode::Headlines => {
            let pad_y = theme.spacing.xs.0 * 2.0;
            let gap = theme.spacing.xxs.0;
            let height_px = (pad_y + header_h + gap + body_lh).ceil();
            RowShapeSpec {
                key: RowShapeKey::Item {
                    mode: NewsViewMode::Headlines,
                    title_lines: 0,
                    body_lines: 1,
                    has_footer: false,
                },
                height_px,
            }
        }
        NewsViewMode::Feed => {
            let avail_w = (width_px - theme.spacing.lg.0 * 2.0 - theme.spacing.sm.0).max(120.0);
            let title_lines = title
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map_or(0, |t| {
                    estimate_wrapped_lines(t, title_ts.font_size.0, avail_w).clamp(1, 2)
                });
            let body_lines = estimate_wrapped_lines(body, body_ts.font_size.0, avail_w).clamp(1, 4);
            let pad_y = theme.spacing.sm.0 * 2.0;
            let title_block = if title_lines > 0 {
                f32::from(title_lines) * title_lh + theme.spacing.xxs.0
            } else {
                0.0
            };
            let body_block = f32::from(body_lines) * body_lh;
            let footer_block = if has_footer {
                theme.spacing.xs.0 + meta_lh.max(18.0)
            } else {
                0.0
            };
            let height_px =
                (pad_y + header_h + theme.spacing.xs.0 + title_block + body_block + footer_block)
                    .ceil();
            RowShapeSpec {
                key: RowShapeKey::Item {
                    mode: NewsViewMode::Feed,
                    title_lines,
                    body_lines,
                    has_footer,
                },
                height_px,
            }
        }
    }
}
