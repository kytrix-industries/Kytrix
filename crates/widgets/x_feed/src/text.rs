use std::borrow::Cow;

use i18n::locale::Locale;
use kytrix_model::domains::{XMedia, XPost, XPostContent, XPostReference, XTextSegment};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    math::{LogicalPoint, LogicalRect, clamp_f32},
    text::shaper::{TextOverflow, TextShaper, TextSpan, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

pub const DAY_HEADER_HEIGHT_PX: f32 = 28.0;
pub const ROW_PAD_X_PX: f32 = 10.0;
pub const ROW_PAD_Y_PX: f32 = 8.0;
pub const ROW_V_GAP_PX: f32 = 4.0;
pub const ROW_H_GAP_PX: f32 = 8.0;
pub const ROW_DIVIDER_PX: f32 = 1.0;
pub const TIMESTAMP_GUTTER_W_PX: f32 = 72.0;
pub const MAX_GUTTER_KEYWORD_BADGES: usize = 3;
pub const GUTTER_TIME_BASE_H_PX: f32 = 34.0;
pub const GUTTER_BADGES_TOP_GAP_PX: f32 = 4.0;
pub const GUTTER_BADGE_H_PX: f32 = 18.0;
pub const GUTTER_BADGE_GAP_PX: f32 = 3.0;
pub const SPARKLINE_RAIL_W_PX: f32 = 112.0;
pub const SPARKLINE_CHART_W_PX: f32 = 104.0;
pub const SPARKLINE_CHART_H_PX: f32 = 28.0;
pub const SPARKLINE_BREAKPOINT_PX: f32 = 500.0;
pub const COMPACT_GUTTER_BREAKPOINT_PX: f32 = 360.0;
pub const TOOLBAR_NARROW_BREAKPOINT_PX: f32 = 520.0;
pub const INSPECTOR_DOCK_BREAKPOINT_PX: f32 = 640.0;
pub const DOCK_INSPECTOR_MIN_WIDTH_PX: f32 = 260.0;
pub const DOCK_INSPECTOR_MAX_WIDTH_PX: f32 = 440.0;
pub const DOCK_FEED_MIN_WIDTH_PX: f32 = 340.0;
pub const DOCK_DIVIDER_PX: f32 = 1.0;
pub const AUTHOR_ROW_HEIGHT_PX: f32 = 20.0;
pub const REPOST_BANNER_HEIGHT_PX: f32 = 16.0;
pub const CHIPS_ROW_HEIGHT_PX: f32 = 22.0;
pub const THUMBNAIL_HEIGHT_PX: f32 = 136.0;
pub const THUMBNAIL_MAX_WIDTH_PX: f32 = 260.0;
pub const QUOTE_CARD_PAD_Y_PX: f32 = 6.0;
pub const QUOTE_CARD_PAD_X_PX: f32 = 8.0;
pub const QUOTE_AUTHOR_HEIGHT_PX: f32 = 16.0;
pub const BODY_MIN_HEIGHT_PX: f32 = 17.0;
pub const QUOTE_MIN_HEIGHT_PX: f32 = 15.0;
pub const MIN_CENTER_WIDTH_PX: f32 = 80.0;
pub const MAX_BODY_LINES: u32 = 3;
pub const MAX_QUOTE_LINES: u32 = 2;
pub const OVERSCAN_ROWS: usize = 6;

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowColumnMetrics {
    pub show_sparkline_rail: bool,
    pub compact_gutter: bool,
    pub center_width_px: f32,
    pub quote_text_width_px: f32,
}

pub fn compute_row_columns(feed_w: f32, show_sparklines_cfg: bool) -> RowColumnMetrics {
    let clean_w = if feed_w.is_finite() && feed_w > 0.0 {
        feed_w
    } else {
        480.0
    };
    let show_sparkline_rail = show_sparklines_cfg && clean_w >= SPARKLINE_BREAKPOINT_PX;
    let compact_gutter = clean_w < COMPACT_GUTTER_BREAKPOINT_PX;

    let mut reserved = 2.0 * ROW_PAD_X_PX;
    if !compact_gutter {
        reserved += TIMESTAMP_GUTTER_W_PX + ROW_H_GAP_PX;
    }
    if show_sparkline_rail {
        reserved += SPARKLINE_RAIL_W_PX + ROW_H_GAP_PX;
    }
    let center_width_px = (clean_w - reserved).max(MIN_CENTER_WIDTH_PX);
    let quote_text_width_px =
        (center_width_px - 2.0 * QUOTE_CARD_PAD_X_PX - 3.0).max(MIN_CENTER_WIDTH_PX * 0.5);

    RowColumnMetrics {
        show_sparkline_rail,
        compact_gutter,
        center_width_px,
        quote_text_width_px,
    }
}

pub fn compute_dock_width(panel_w: f32) -> f32 {
    if !(panel_w.is_finite() && panel_w > 0.0) {
        return DOCK_INSPECTOR_MIN_WIDTH_PX;
    }
    let max_from_panel = DOCK_INSPECTOR_MIN_WIDTH_PX
        + (panel_w - DOCK_FEED_MIN_WIDTH_PX - DOCK_DIVIDER_PX - DOCK_INSPECTOR_MIN_WIDTH_PX)
            .max(0.0);
    let upper = DOCK_INSPECTOR_MAX_WIDTH_PX
        .min(max_from_panel)
        .max(DOCK_INSPECTOR_MIN_WIDTH_PX);
    clamp_f32((panel_w * 0.36).round(), DOCK_INSPECTOR_MIN_WIDTH_PX, upper)
}

#[derive(Clone, Copy, Debug)]
pub struct PostDisplayParts<'a> {
    pub is_repost: bool,
    pub reposter_user_id: Option<u64>,
    pub primary_content: &'a XPostContent,
    pub quoted_content: Option<&'a XPostContent>,
}

pub fn post_display_parts(post: &XPost) -> PostDisplayParts<'_> {
    match post.reference.as_deref() {
        Some(XPostReference::Repost(rep)) => PostDisplayParts {
            is_repost: true,
            reposter_user_id: Some(post.content.x_user_id),
            primary_content: &rep.content,
            quoted_content: rep.quote.as_ref(),
        },
        Some(XPostReference::Quote(quote)) => PostDisplayParts {
            is_repost: false,
            reposter_user_id: None,
            primary_content: &post.content,
            quoted_content: Some(quote),
        },
        None => PostDisplayParts {
            is_repost: false,
            reposter_user_id: None,
            primary_content: &post.content,
            quoted_content: None,
        },
    }
}

pub fn post_effective_media(post: &XPost) -> &[XMedia] {
    let parts = post_display_parts(post);
    if !parts.primary_content.media.is_empty() {
        return &parts.primary_content.media;
    }
    if let Some(quote) = parts.quoted_content
        && !quote.media.is_empty()
    {
        return &quote.media;
    }
    if !post.content.media.is_empty() {
        return &post.content.media;
    }
    &[]
}

pub fn post_x_url(username: &str, post_id: u64) -> SmolStr {
    let trimmed = username.trim().trim_start_matches('@');
    if trimmed.is_empty() {
        format_smolstr!("https://x.com/i/web/status/{post_id}")
    } else {
        format_smolstr!("https://x.com/{trimmed}/status/{post_id}")
    }
}

pub fn flatten_segments(segments: &[XTextSegment]) -> SmolStr {
    if segments.is_empty() {
        return SmolStr::default();
    }
    let total_cap: usize = segments
        .iter()
        .map(|s| {
            if !s.text.is_empty() {
                s.text.len()
            } else {
                s.url.as_ref().map_or(0, SmolStr::len)
            }
        })
        .sum();
    let mut out = String::with_capacity(total_cap);
    for seg in segments {
        if !seg.text.is_empty() {
            out.push_str(seg.text.as_str());
        } else if let Some(url) = &seg.url {
            out.push_str(url.as_str());
        }
    }
    SmolStr::new(out.trim())
}

pub fn push_folded_lowercase(out: &mut String, raw: &str) {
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

pub fn fold_lowercase(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_folded_lowercase(&mut out, raw);
    out
}

pub fn normalize_search_lower(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SmolStr::default();
    }
    SmolStr::new(fold_lowercase(trimmed))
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

pub fn text_translation_flags(body: &str, quote_body: Option<&str>) -> (bool, bool) {
    let (c_cjk, c_lat, c_oth) = count_script_classes(body);
    let mut needs_en = needs_translation_from_counts(c_cjk, c_lat, c_oth, Locale::En);
    let mut needs_zh = needs_translation_from_counts(c_cjk, c_lat, c_oth, Locale::ZhCn);
    if let Some(q) = quote_body
        && (!needs_en || !needs_zh)
    {
        let (q_cjk, q_lat, q_oth) = count_script_classes(q);
        needs_en |= needs_translation_from_counts(q_cjk, q_lat, q_oth, Locale::En);
        needs_zh |= needs_translation_from_counts(q_cjk, q_lat, q_oth, Locale::ZhCn);
    }
    (needs_en, needs_zh)
}

#[derive(Clone, Copy, Debug)]
pub struct RichTextPalette {
    pub url_color: Color,
    pub mention_color: Color,
    pub cashtag_color: Color,
    pub hashtag_color: Color,
    pub search_color: Color,
    pub highlight_color: Color,
}

impl RichTextPalette {
    pub fn from_theme(theme: &Theme) -> Self {
        Self {
            url_color: theme.palette.info,
            mention_color: theme.palette.accent,
            cashtag_color: theme.palette.accent,
            hashtag_color: theme.palette.text_secondary,
            search_color: theme.palette.warning,
            highlight_color: theme.palette.warning,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct TaggedRange {
    start: usize,
    end: usize,
    priority: u8,
    color: Color,
    weight: Option<u16>,
    underline: Option<bool>,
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

fn fold_needle(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    let needs_fold = trimmed
        .chars()
        .any(|ch| ch.is_uppercase() || ch == '\u{0130}' || ch == '\u{0307}');
    if needs_fold {
        Cow::Owned(fold_lowercase(trimmed))
    } else {
        Cow::Borrowed(trimmed)
    }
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

fn scan_syntax_ranges(text: &str, colors: RichTextPalette, out: &mut Vec<TaggedRange>) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        let tail = &bytes[i..];

        if (tail.len() >= 7 && tail[..7].eq_ignore_ascii_case(b"http://"))
            || (tail.len() >= 8 && tail[..8].eq_ignore_ascii_case(b"https://"))
        {
            let start = i;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut end = i;
            while end > start
                && matches!(
                    bytes[end - 1],
                    b'.' | b',' | b')' | b']' | b';' | b':' | b'!' | b'?'
                )
            {
                end -= 1;
            }
            if end > start {
                out.push(TaggedRange {
                    start,
                    end,
                    priority: 1,
                    color: colors.url_color,
                    weight: None,
                    underline: Some(true),
                });
            }
            continue;
        }

        if b == b'@' && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if i > start + 1 {
                out.push(TaggedRange {
                    start,
                    end: i,
                    priority: 1,
                    color: colors.mention_color,
                    weight: Some(500),
                    underline: None,
                });
            }
            continue;
        }

        if b == b'$'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'$'))
            && i + 1 < len
            && bytes[i + 1].is_ascii_alphabetic()
        {
            let start = i;
            i += 1;
            while i < len
                && i - start <= 11
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.')
            {
                i += 1;
            }
            if i > start + 1 {
                out.push(TaggedRange {
                    start,
                    end: i,
                    priority: 2,
                    color: colors.cashtag_color,
                    weight: Some(600),
                    underline: None,
                });
            }
            continue;
        }

        if b == b'#'
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'#'
                    || bytes[i - 1] == b'_'))
        {
            let start = i;
            let mut end = i + 1;
            let mut has_letter = false;
            if end < len {
                for ch in text[end..].chars() {
                    if ch.is_alphanumeric() || ch == '_' {
                        if ch.is_alphabetic() {
                            has_letter = true;
                        }
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
            }
            if end > start + 1 && has_letter {
                out.push(TaggedRange {
                    start,
                    end,
                    priority: 1,
                    color: colors.hashtag_color,
                    weight: None,
                    underline: None,
                });
                i = end;
                continue;
            }
        }

        if b.is_ascii() {
            i += 1;
        } else {
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
}

pub fn build_rich_text_spans(
    text: &str,
    search_needle_lower: &str,
    highlight_keywords: &[SmolStr],
    colors: RichTextPalette,
) -> Vec<TextSpan> {
    if text.is_empty() {
        return Vec::new();
    }

    let mut tagged = Vec::new();
    scan_syntax_ranges(text, colors, &mut tagged);

    let search_clean = fold_needle(search_needle_lower);
    let has_keywords = highlight_keywords.iter().any(|k| !k.trim().is_empty());
    if !search_clean.is_empty() || has_keywords {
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

        let mut matches = Vec::new();
        for kw in highlight_keywords {
            let kw_clean = fold_needle(kw.as_str());
            if !kw_clean.is_empty() {
                matches.clear();
                collect_folded_matches(
                    &folded,
                    &orig_starts,
                    &orig_ends,
                    kw_clean.as_ref(),
                    &mut matches,
                );
                for &(start, end) in &matches {
                    tagged.push(TaggedRange {
                        start,
                        end,
                        priority: 3,
                        color: colors.highlight_color,
                        weight: Some(600),
                        underline: None,
                    });
                }
            }
        }

        if !search_clean.is_empty() {
            matches.clear();
            collect_folded_matches(
                &folded,
                &orig_starts,
                &orig_ends,
                search_clean.as_ref(),
                &mut matches,
            );
            for &(start, end) in &matches {
                tagged.push(TaggedRange {
                    start,
                    end,
                    priority: 4,
                    color: colors.search_color,
                    weight: Some(600),
                    underline: Some(true),
                });
            }
        }
    }

    if tagged.is_empty() {
        return Vec::new();
    }

    let mut boundaries: Vec<usize> = Vec::with_capacity(tagged.len() * 2);
    for r in &tagged {
        if r.start < r.end && text.is_char_boundary(r.start) && text.is_char_boundary(r.end) {
            boundaries.push(r.start);
            boundaries.push(r.end);
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut spans: Vec<TextSpan> = Vec::with_capacity(boundaries.len());
    for pair in boundaries.windows(2) {
        let seg_start = pair[0];
        let seg_end = pair[1];
        if seg_start >= seg_end {
            continue;
        }
        let best = tagged
            .iter()
            .filter(|r| r.start <= seg_start && r.end >= seg_end)
            .max_by_key(|r| r.priority);
        let Some(winner) = best else {
            continue;
        };
        if let Some(prev) = spans.last_mut()
            && prev.end == seg_start
            && prev.color == Some(winner.color)
            && prev.font_weight == winner.weight
            && prev.underline == winner.underline
        {
            prev.end = seg_end;
        } else {
            spans.push(TextSpan {
                start: seg_start,
                end: seg_end,
                color: Some(winner.color),
                font_weight: winner.weight,
                font_slant: None,
                underline: winner.underline,
            });
        }
    }

    spans
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RowShapeFlags {
    pub has_repost: bool,
    pub has_quote: bool,
    pub has_thumbnail: bool,
    pub has_chips: bool,
    pub show_sparkline_rail: bool,
    pub compact_gutter: bool,
    pub gutter_keyword_badges: u8,
}

impl RowShapeFlags {
    pub const fn pack_bits(self) -> u8 {
        let badges = if self.gutter_keyword_badges > MAX_GUTTER_KEYWORD_BADGES as u8 {
            MAX_GUTTER_KEYWORD_BADGES as u8
        } else {
            self.gutter_keyword_badges
        };
        (self.has_repost as u8)
            | ((self.has_quote as u8) << 1)
            | ((self.has_thumbnail as u8) << 2)
            | ((self.has_chips as u8) << 3)
            | ((self.show_sparkline_rail as u8) << 4)
            | ((self.compact_gutter as u8) << 5)
            | (badges << 6)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RowShapeKey {
    DayHeader,
    Post {
        has_repost: bool,
        has_quote: bool,
        has_thumbnail: bool,
        has_chips: bool,
        show_sparkline_rail: bool,
        compact_gutter: bool,
        gutter_keyword_badges: u8,
        body_h_px: u16,
        quote_h_px: u16,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactRowMetrics {
    pub shape: RowShapeKey,
    pub body_h: f32,
    pub quote_h: f32,
    pub total_h: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct RowMeasureInput<'a> {
    pub body_text: &'a str,
    pub quote_text: Option<&'a str>,
    pub flags: RowShapeFlags,
    pub center_width_px: f32,
    pub quote_text_width_px: f32,
}

pub const fn day_header_metrics() -> ExactRowMetrics {
    ExactRowMetrics {
        shape: RowShapeKey::DayHeader,
        body_h: 0.0,
        quote_h: 0.0,
        total_h: DAY_HEADER_HEIGHT_PX,
    }
}

pub fn post_row_metrics(
    flags: RowShapeFlags,
    raw_body_h: f32,
    raw_quote_h: f32,
) -> ExactRowMetrics {
    let body_h = if raw_body_h.is_finite() && raw_body_h > 0.0 {
        raw_body_h.ceil().max(BODY_MIN_HEIGHT_PX)
    } else {
        0.0
    };
    let quote_h = if flags.has_quote {
        if raw_quote_h.is_finite() && raw_quote_h > 0.0 {
            raw_quote_h.ceil().max(QUOTE_MIN_HEIGHT_PX)
        } else {
            QUOTE_MIN_HEIGHT_PX
        }
    } else {
        0.0
    };

    let mut content_h = AUTHOR_ROW_HEIGHT_PX;
    if flags.has_repost {
        content_h += REPOST_BANNER_HEIGHT_PX + ROW_V_GAP_PX;
    }
    if body_h > 0.0 {
        content_h += ROW_V_GAP_PX + body_h;
    }
    if flags.has_quote {
        let card_h = 2.0 * QUOTE_CARD_PAD_Y_PX + QUOTE_AUTHOR_HEIGHT_PX + ROW_V_GAP_PX + quote_h;
        content_h += ROW_V_GAP_PX + card_h;
    }
    if flags.has_thumbnail {
        content_h += ROW_V_GAP_PX + THUMBNAIL_HEIGHT_PX;
    }
    if flags.has_chips {
        content_h += ROW_V_GAP_PX + CHIPS_ROW_HEIGHT_PX;
    }
    let min_side_h = if flags.show_sparkline_rail {
        SPARKLINE_CHART_H_PX + 18.0
    } else {
        AUTHOR_ROW_HEIGHT_PX + BODY_MIN_HEIGHT_PX
    };
    let gutter_keyword_badges = if flags.compact_gutter {
        0
    } else {
        flags
            .gutter_keyword_badges
            .min(MAX_GUTTER_KEYWORD_BADGES as u8)
    };
    let gutter_h = if flags.compact_gutter {
        0.0
    } else if gutter_keyword_badges == 0 {
        GUTTER_TIME_BASE_H_PX
    } else {
        let count = f32::from(gutter_keyword_badges);
        GUTTER_TIME_BASE_H_PX
            + GUTTER_BADGES_TOP_GAP_PX
            + count * GUTTER_BADGE_H_PX
            + (count - 1.0) * GUTTER_BADGE_GAP_PX
    };
    let total_h = 2.0 * ROW_PAD_Y_PX + content_h.max(min_side_h).max(gutter_h) + ROW_DIVIDER_PX;

    let body_h_px = if body_h > 0.0 {
        clamp_f32(body_h, BODY_MIN_HEIGHT_PX, f32::from(u16::MAX)) as u16
    } else {
        0
    };
    let quote_h_px = if quote_h > 0.0 {
        clamp_f32(quote_h, QUOTE_MIN_HEIGHT_PX, f32::from(u16::MAX)) as u16
    } else {
        0
    };

    ExactRowMetrics {
        shape: RowShapeKey::Post {
            has_repost: flags.has_repost,
            has_quote: flags.has_quote,
            has_thumbnail: flags.has_thumbnail,
            has_chips: flags.has_chips,
            show_sparkline_rail: flags.show_sparkline_rail,
            compact_gutter: flags.compact_gutter,
            gutter_keyword_badges,
            body_h_px,
            quote_h_px,
        },
        body_h,
        quote_h,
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

fn estimate_wrapped_lines(
    text: &str,
    font_size_px: f32,
    avail_width_px: f32,
    max_lines: u32,
) -> u32 {
    let trimmed = text.trim();
    if trimmed.is_empty() || max_lines == 0 {
        return 0;
    }
    let clean_w = if avail_width_px.is_finite() && avail_width_px > 0.0 {
        avail_width_px
    } else {
        MIN_CENTER_WIDTH_PX
    };
    let width_budget = clean_w.max(font_size_px * 4.0);
    let space_w = font_size_px * 0.30;
    if trimmed.is_ascii() {
        let char_w = font_size_px * 0.58;
        if (trimmed.len() as f32) * char_w <= width_budget && !trimmed.as_bytes().contains(&b'\n') {
            return 1;
        }
        let mut lines = 1u32;
        let mut line_w = 0.0_f32;
        for (line_idx, raw_line) in trimmed.split('\n').enumerate() {
            if line_idx > 0 {
                lines += 1;
                if lines >= max_lines {
                    return max_lines;
                }
                line_w = 0.0;
            }
            let mut first_word = true;
            for word in raw_line.split_ascii_whitespace() {
                let word_w = word.len() as f32 * char_w;
                if !first_word {
                    if line_w + space_w + word_w <= width_budget {
                        line_w += space_w + word_w;
                        continue;
                    }
                    lines += 1;
                    if lines >= max_lines {
                        return max_lines;
                    }
                    line_w = 0.0;
                }
                first_word = false;
                if word_w <= width_budget {
                    line_w = word_w;
                } else {
                    for _ in 0..word.len() {
                        if line_w + char_w > width_budget && line_w > 0.0 {
                            lines += 1;
                            if lines >= max_lines {
                                return max_lines;
                            }
                            line_w = char_w;
                        } else {
                            line_w += char_w;
                        }
                    }
                }
            }
        }
        return lines.min(max_lines);
    }
    let mut lines = 1u32;
    let mut line_w = 0.0_f32;

    for (line_idx, raw_line) in trimmed.split('\n').enumerate() {
        if line_idx > 0 {
            lines += 1;
            if lines >= max_lines {
                return max_lines;
            }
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
                if lines >= max_lines {
                    return max_lines;
                }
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
                        if lines >= max_lines {
                            return max_lines;
                        }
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
                        if lines >= max_lines {
                            return max_lines;
                        }
                        line_w = cw;
                    } else {
                        line_w += cw;
                    }
                }
            }
        }
    }

    lines.min(max_lines)
}

pub fn estimate_row_height_with_font(
    input: &RowMeasureInput<'_>,
    body_fs: f32,
    body_lh: f32,
    quote_fs: f32,
    quote_lh: f32,
) -> ExactRowMetrics {
    let body_lines = estimate_wrapped_lines(
        input.body_text,
        body_fs,
        input.center_width_px,
        MAX_BODY_LINES,
    );
    let raw_body_h = if body_lines > 0 {
        (body_lines as f32 * body_fs * body_lh).ceil()
    } else {
        0.0
    };
    let raw_quote_h = if let Some(q) = input.quote_text {
        let q_lines =
            estimate_wrapped_lines(q, quote_fs, input.quote_text_width_px, MAX_QUOTE_LINES);
        if q_lines > 0 {
            (q_lines as f32 * quote_fs * quote_lh).ceil()
        } else {
            QUOTE_MIN_HEIGHT_PX
        }
    } else {
        0.0
    };
    post_row_metrics(input.flags, raw_body_h, raw_quote_h)
}

pub fn estimate_row_height(input: &RowMeasureInput<'_>, theme: &Theme) -> ExactRowMetrics {
    let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
    let quote_ts = theme.text_style(TextRole::Meta, theme.palette.text_secondary);
    estimate_row_height_with_font(
        input,
        body_ts.font_size.value(),
        body_ts.line_height,
        quote_ts.font_size.value(),
        quote_ts.line_height,
    )
}

pub fn measure_row_height_exact(
    shaper: &mut TextShaper,
    input: &RowMeasureInput<'_>,
    theme: &Theme,
) -> ExactRowMetrics {
    let body_w = if input.center_width_px.is_finite() && input.center_width_px > 0.0 {
        input.center_width_px.max(MIN_CENTER_WIDTH_PX)
    } else {
        MIN_CENTER_WIDTH_PX
    };
    let raw_body_h = if input.body_text.trim().is_empty() {
        0.0
    } else {
        let body_ts = theme
            .text_style(TextRole::Body, theme.palette.text_primary)
            .with_wrap(TextWrap::Word)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(MAX_BODY_LINES));
        let shaped = shaper.shape(input.body_text, &[], &body_ts, Some(body_w));
        if shaped.height.is_finite() && shaped.height > 0.0 {
            shaped.height
        } else {
            BODY_MIN_HEIGHT_PX
        }
    };

    let raw_quote_h = if let Some(quote) = input.quote_text {
        if quote.trim().is_empty() {
            QUOTE_MIN_HEIGHT_PX
        } else {
            let quote_w =
                if input.quote_text_width_px.is_finite() && input.quote_text_width_px > 0.0 {
                    input.quote_text_width_px.max(MIN_CENTER_WIDTH_PX * 0.5)
                } else {
                    MIN_CENTER_WIDTH_PX * 0.5
                };
            let quote_ts = theme
                .text_style(TextRole::Meta, theme.palette.text_secondary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(MAX_QUOTE_LINES));
            let shaped = shaper.shape(quote, &[], &quote_ts, Some(quote_w));
            if shaped.height.is_finite() && shaped.height > 0.0 {
                shaped.height
            } else {
                QUOTE_MIN_HEIGHT_PX
            }
        }
    } else {
        0.0
    };

    post_row_metrics(input.flags, raw_body_h, raw_quote_h)
}

pub fn rect_contains_xy(rect: LogicalRect, x: f32, y: f32) -> bool {
    let rx = rect.origin.x.value();
    let ry = rect.origin.y.value();
    let rw = rect.size.width.value();
    let rh = rect.size.height.value();
    if !(x.is_finite()
        && y.is_finite()
        && rx.is_finite()
        && ry.is_finite()
        && rw.is_finite()
        && rh.is_finite()
        && rw > 0.0
        && rh > 0.0)
    {
        return false;
    }
    let max_x = rx + rw.max(0.0);
    let max_y = ry + rh.max(0.0);
    x >= rx && x <= max_x && y >= ry && y <= max_y
}

pub fn point_in_rect(point: LogicalPoint, rect: LogicalRect) -> bool {
    rect_contains_xy(rect, point.x.value(), point.y.value())
}

pub fn node_visual_hit_test(window: &Window, node: NodeId, point: LogicalPoint) -> bool {
    point_in_rect(point, window.node_visual_rect(node))
}
