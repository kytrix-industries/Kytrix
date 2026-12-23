use i18n::locale::Locale;
use smol_str::SmolStr;
use ui::{
    color::Color,
    math::clamp_f32,
    text::shaper::TextSpan,
    theme::{TextRole, Theme},
};

use crate::config::NewsViewMode;

pub const DAY_HEADER_HEIGHT_PX: f32 = 28.0;
pub const ROW_PAD_X_PX: f32 = 8.0;
pub const ROW_PAD_Y_PX: f32 = 6.0;
pub const ROW_V_GAP_PX: f32 = 4.0;
pub const HEADLINE_GAP_PX: f32 = 6.0;
pub const BADGE_HEIGHT_PX: f32 = 18.0;
pub const META_ROW_HEIGHT_PX: f32 = 16.0;
pub const ROW_DIVIDER_PX: f32 = 1.0;
pub const HEADLINES_ITEM_HEIGHT_PX: f32 = 52.0;
pub const OVERSCAN_ROWS: usize = 6;
pub const FEED_BODY_MIN_HEIGHT_PX: f32 = 17.0;
pub const MIN_TEXT_AVAIL_WIDTH_PX: f32 = 40.0;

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

fn fold_needle(raw: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = raw.trim();
    let needs_fold = trimmed
        .chars()
        .any(|ch| ch.is_uppercase() || ch == '\u{0130}' || ch == '\u{0307}');
    if needs_fold {
        std::borrow::Cow::Owned(fold_lowercase(trimmed))
    } else {
        std::borrow::Cow::Borrowed(trimmed)
    }
}

pub fn compute_search_highlight_ranges(
    text: &str,
    search_needle_lower: &str,
) -> Vec<(usize, usize)> {
    let trimmed = search_needle_lower.trim();
    if text.is_empty() || trimmed.is_empty() {
        return Vec::new();
    }

    if text.is_ascii() && trimmed.is_ascii() {
        let h = text.as_bytes();
        let n = trimmed.as_bytes();
        if h.len() < n.len() {
            return Vec::new();
        }
        let first = n[0].to_ascii_lowercase();
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut cursor = 0usize;
        let limit = h.len() - n.len();
        while cursor <= limit {
            if h[cursor].to_ascii_lowercase() == first
                && h[cursor..cursor + n.len()].eq_ignore_ascii_case(n)
            {
                let end = cursor + n.len();
                if let Some(last) = ranges.last_mut()
                    && cursor <= last.1
                {
                    last.1 = last.1.max(end);
                } else {
                    ranges.push((cursor, end));
                }
            }
            cursor += 1;
        }
        return ranges;
    }

    let search_clean = fold_needle(trimmed);
    if search_clean.is_empty() {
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

    let mut ranges = Vec::new();
    collect_folded_matches(
        &folded,
        &orig_starts,
        &orig_ends,
        search_clean.as_ref(),
        &mut ranges,
    );
    merge_intervals(&mut ranges);
    ranges
}

pub fn build_search_highlight_spans(
    text: &str,
    search_needle_lower: &str,
    search_color: Color,
) -> Vec<TextSpan> {
    compute_search_highlight_ranges(text, search_needle_lower)
        .into_iter()
        .map(|(start, end)| TextSpan {
            start,
            end,
            color: Some(search_color),
            font_weight: None,
            font_slant: None,
            underline: None,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RowShapeKey {
    DayHeader,
    HeadlinesItem,
    FeedItem {
        has_title: bool,
        primary_h_px: u16,
        body_h_px: u16,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactRowMetrics {
    pub shape: RowShapeKey,
    pub primary_h: f32,
    pub body_h: f32,
    pub total_h: f32,
}

pub const fn day_header_metrics() -> ExactRowMetrics {
    ExactRowMetrics {
        shape: RowShapeKey::DayHeader,
        primary_h: 0.0,
        body_h: 0.0,
        total_h: DAY_HEADER_HEIGHT_PX,
    }
}

pub const fn headlines_row_metrics() -> ExactRowMetrics {
    ExactRowMetrics {
        shape: RowShapeKey::HeadlinesItem,
        primary_h: BADGE_HEIGHT_PX,
        body_h: 0.0,
        total_h: HEADLINES_ITEM_HEIGHT_PX,
    }
}

pub fn feed_row_metrics(has_title: bool, raw_primary_h: f32, raw_body_h: f32) -> ExactRowMetrics {
    let primary_h = if raw_primary_h.is_finite() {
        raw_primary_h.ceil().max(BADGE_HEIGHT_PX)
    } else {
        BADGE_HEIGHT_PX
    };
    let body_h = if has_title {
        if raw_body_h.is_finite() {
            raw_body_h.ceil().max(FEED_BODY_MIN_HEIGHT_PX)
        } else {
            FEED_BODY_MIN_HEIGHT_PX
        }
    } else {
        0.0
    };
    let total_h = if has_title {
        2.0 * ROW_PAD_Y_PX
            + primary_h
            + ROW_V_GAP_PX
            + body_h
            + ROW_V_GAP_PX
            + META_ROW_HEIGHT_PX
            + ROW_DIVIDER_PX
    } else {
        2.0 * ROW_PAD_Y_PX + primary_h + ROW_V_GAP_PX + META_ROW_HEIGHT_PX + ROW_DIVIDER_PX
    };
    let primary_h_px = clamp_f32(primary_h, BADGE_HEIGHT_PX, f32::from(u16::MAX)) as u16;
    let body_h_px = if has_title {
        clamp_f32(body_h, FEED_BODY_MIN_HEIGHT_PX, f32::from(u16::MAX)) as u16
    } else {
        0
    };
    ExactRowMetrics {
        shape: RowShapeKey::FeedItem {
            has_title,
            primary_h_px,
            body_h_px,
        },
        primary_h,
        body_h,
        total_h,
    }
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
    let clean_w = if avail_width_px.is_finite() {
        avail_width_px
    } else {
        MIN_TEXT_AVAIL_WIDTH_PX
    };
    let width_budget = clean_w.max(font_size_px * 4.0);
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
            let word_w = if word.is_ascii() {
                word.len() as f32 * (font_size_px * 0.58)
            } else {
                let mut acc = 0.0_f32;
                for ch in word.chars() {
                    acc += char_width_estimate(ch, font_size_px);
                }
                acc
            };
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
            } else if word.is_ascii() {
                let cw = font_size_px * 0.58;
                for _ in 0..word.len() {
                    if line_w + cw > width_budget && line_w > 0.0 {
                        lines += 1;
                        line_w = cw;
                    } else {
                        line_w += cw;
                    }
                }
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

pub fn estimate_row_shape_with_metrics(
    mode: NewsViewMode,
    feed_w: f32,
    badge_width_px: f32,
    title: Option<&str>,
    body: &str,
    title_fs: f32,
    title_lh: f32,
    body_fs: f32,
    body_lh: f32,
) -> ExactRowMetrics {
    match mode {
        NewsViewMode::Headlines => headlines_row_metrics(),
        NewsViewMode::Feed => {
            let clean_w = if feed_w.is_finite() && feed_w > 0.0 {
                feed_w
            } else {
                320.0
            };
            let clean_badge_w = if badge_width_px.is_finite() && badge_width_px >= 0.0 {
                badge_width_px
            } else {
                44.0
            };
            let line1_avail_w = (clean_w - 2.0 * ROW_PAD_X_PX - clean_badge_w - HEADLINE_GAP_PX)
                .max(MIN_TEXT_AVAIL_WIDTH_PX);
            let body_avail_w = (clean_w - 2.0 * ROW_PAD_X_PX).max(MIN_TEXT_AVAIL_WIDTH_PX);

            let clean_title = title.map(str::trim).filter(|t| !t.is_empty());
            let body_line_px = body_fs * body_lh;

            if let Some(t) = clean_title {
                let title_line_px = title_fs * title_lh;
                let title_lines = estimate_wrapped_lines(t, title_fs, line1_avail_w).clamp(1, 2);
                let body_lines = estimate_wrapped_lines(body, body_fs, body_avail_w).clamp(1, 4);
                let primary_h = (f32::from(title_lines) * title_line_px)
                    .ceil()
                    .max(BADGE_HEIGHT_PX);
                let body_h = (f32::from(body_lines) * body_line_px)
                    .ceil()
                    .max(FEED_BODY_MIN_HEIGHT_PX);
                feed_row_metrics(true, primary_h, body_h)
            } else {
                let body_lines = estimate_wrapped_lines(body, body_fs, line1_avail_w).clamp(1, 4);
                let primary_h = (f32::from(body_lines) * body_line_px)
                    .ceil()
                    .max(BADGE_HEIGHT_PX);
                feed_row_metrics(false, primary_h, 0.0)
            }
        }
    }
}

pub fn estimate_row_shape(
    mode: NewsViewMode,
    feed_w: f32,
    badge_width_px: f32,
    title: Option<&str>,
    body: &str,
    theme: &Theme,
) -> ExactRowMetrics {
    if mode == NewsViewMode::Headlines {
        return headlines_row_metrics();
    }
    let title_ts = theme.text_style(TextRole::PanelTitle, theme.palette.text_primary);
    let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
    estimate_row_shape_with_metrics(
        mode,
        feed_w,
        badge_width_px,
        title,
        body,
        title_ts.font_size.0,
        title_ts.line_height,
        body_ts.font_size.0,
        body_ts.line_height,
    )
}

pub fn normalize_search_lower(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        SmolStr::default()
    } else {
        SmolStr::new(fold_lowercase(trimmed))
    }
}
