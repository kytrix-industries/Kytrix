use std::{borrow::Cow, cmp::Ordering, collections::VecDeque, ops::Range, sync::Arc};

use ahash::{AHashMap, AHashSet};
use i18n::t;
use kytrix_model::{
    domains::{
        XFeedEvent, XMedia, XPost, XPostContent, XPostReference, XPostsBatch, XRepostedPost,
        XSelection, XSelectionStatus, XTextSegment, XUserProfile,
    },
    error::{KytrixError, MutationUnknown},
    session::SessionEntitlements,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui::{
    math::clamp_f32,
    text::shaper::{TextShaper, TextWrap},
    theme::{TextRole, Theme},
};
use widget::services::LanguageState;

use crate::{
    config::{FeedLayoutMode, MediaDisplayMode, XFeedConfig},
    flash::FlashTier,
    media::{MAX_MEDIA_URLS, MediaTier, plausible_media_url, push_plausible_url},
    translate::{TranslationCache, TranslationEntry, TranslationStatus, needs_translation_en_zh},
};

pub const MAX_TWEETS: usize = 500;
pub const HISTORY_FETCH_LIMIT: u16 = 100;
pub const MAX_TWEET_AUTHORS: usize = 3;
pub const AVATAR_SIZE_PX: f32 = 36.0;
pub const COMPACT_AVATAR_SIZE_PX: f32 = 28.0;
pub const QUOTE_AVATAR_SIZE_PX: f32 = 22.0;
pub const NARROW_CARD_BREAKPOINT_PX: f32 = 420.0;
const MAX_HEIGHT_CACHE_ENTRIES: usize = 4_096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorProfile {
    pub x_user_id: u64,
    pub username: SmolStr,
    pub display_name: SmolStr,
    pub avatar_url: SmolStr,
    pub verified: bool,
    pub revision: u64,
    pub description: SmolStr,
    pub followers_count: u64,
    pub following_count: u64,
    pub protected: bool,
    pub username_lower: SmolStr,
    pub display_name_lower: SmolStr,
    pub is_fallback: bool,
}

impl From<XUserProfile> for AuthorProfile {
    fn from(profile: XUserProfile) -> Self {
        let username_lower = SmolStr::new(profile.username.to_lowercase());
        let display_name_lower = SmolStr::new(profile.display_name.to_lowercase());
        Self {
            x_user_id: profile.x_user_id,
            username: profile.username,
            display_name: profile.display_name,
            avatar_url: profile.avatar_url,
            verified: profile.verified,
            revision: profile.revision,
            description: profile.description,
            followers_count: profile.followers_count,
            following_count: profile.following_count,
            protected: profile.protected,
            username_lower,
            display_name_lower,
            is_fallback: false,
        }
    }
}

impl AuthorProfile {
    pub fn fallback(x_user_id: u64) -> Self {
        let username = format_smolstr!("user_{x_user_id}");
        let display_name = format_smolstr!("@{x_user_id}");
        let username_lower = SmolStr::new(username.to_lowercase());
        let display_name_lower = SmolStr::new(display_name.to_lowercase());
        Self {
            x_user_id,
            username,
            display_name,
            avatar_url: SmolStr::new_static(""),
            verified: false,
            revision: 0,
            description: SmolStr::new_static(""),
            followers_count: 0,
            following_count: 0,
            protected: false,
            username_lower,
            display_name_lower,
            is_fallback: true,
        }
    }

    pub fn permalink(&self, post_id: u64) -> SmolStr {
        if self.is_fallback || self.username.is_empty() {
            format_smolstr!("https://x.com/i/web/status/{post_id}")
        } else {
            format_smolstr!("https://x.com/{}/status/{post_id}", self.username)
        }
    }
}

pub fn tweet_url(username: &str, tweet_id: u64) -> SmolStr {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        format_smolstr!("https://x.com/i/web/status/{tweet_id}")
    } else {
        format_smolstr!("https://x.com/{trimmed}/status/{tweet_id}")
    }
}

pub fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    !authority.is_empty() && !authority.contains('@')
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TweetMediaKind {
    Image,
    Video,
    Gif,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetMediaItem {
    pub kind: TweetMediaKind,
    pub preview_url: SmolStr,
    pub action_url: Option<SmolStr>,
    pub width: u32,
    pub height: u32,
    pub poster_only: bool,
}

impl TweetMediaItem {
    pub fn aspect_ratio(&self) -> f32 {
        if self.width == 0 || self.height == 0 {
            16.0 / 9.0
        } else {
            clamp_f32(self.width as f32 / self.height as f32, 0.5, 2.5)
        }
    }
}

impl From<XMedia> for TweetMediaItem {
    fn from(media: XMedia) -> Self {
        match media {
            XMedia::Image {
                image_url,
                width,
                height,
            } => Self {
                kind: TweetMediaKind::Image,
                preview_url: image_url,
                action_url: None,
                width,
                height,
                poster_only: false,
            },
            XMedia::Video {
                playback_url,
                thumbnail_url,
                width,
                height,
            } => Self {
                kind: TweetMediaKind::Video,
                preview_url: thumbnail_url,
                action_url: (!playback_url.trim().is_empty()).then_some(playback_url),
                width,
                height,
                poster_only: false,
            },
            XMedia::Gif {
                animation_url,
                image_url,
                width,
                height,
            } => {
                let poster_only =
                    animation_url != image_url && !is_animated_image_url(image_url.as_str());
                Self {
                    kind: TweetMediaKind::Gif,
                    preview_url: image_url,
                    action_url: (!animation_url.trim().is_empty()).then_some(animation_url),
                    width,
                    height,
                    poster_only,
                }
            }
        }
    }
}

fn is_animated_image_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or_default();
    path.ends_with(".gif")
        || path.ends_with(".webp")
        || lower.split_once('?').is_some_and(|(_, query)| {
            query
                .split('&')
                .any(|field| matches!(field.split_once('='), Some(("format", "gif" | "webp"))))
        })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetTextLink {
    pub range: Range<usize>,
    pub url: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetText {
    pub text: SmolStr,
    pub links: Arc<[TweetTextLink]>,
}

impl TweetText {
    pub fn from_segments(segments: Vec<XTextSegment>) -> Self {
        let capacity = segments.iter().map(|segment| segment.text.len()).sum();
        let mut text = String::with_capacity(capacity);
        let mut links = Vec::with_capacity(segments.len());
        for segment in segments {
            let start = text.len();
            text.push_str(segment.text.as_str());
            if let Some(url) = segment.url {
                links.push(TweetTextLink {
                    range: start..text.len(),
                    url,
                });
            }
        }
        Self {
            text: SmolStr::new(text),
            links: links.into(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TweetReferenceItem {
    Repost(Arc<TweetItem>),
    Quote(Arc<TweetItem>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TweetItem {
    pub tweet_id: u64,
    pub edit_root_id: u64,
    pub timestamp: i64,
    pub x_user_id: u64,
    pub is_self_thread: bool,
    pub is_backfill: bool,
    pub stage: u8,
    pub is_edited: bool,
    pub text: TweetText,
    pub reference: Option<TweetReferenceItem>,
    pub media: Arc<[TweetMediaItem]>,
}

impl TweetItem {
    pub fn displayed(&self) -> (&Self, bool) {
        match self.reference.as_ref() {
            Some(TweetReferenceItem::Repost(inner)) => (inner, true),
            Some(TweetReferenceItem::Quote(_)) | None => (self, false),
        }
    }

    pub fn quoted(&self) -> Option<&Arc<Self>> {
        match self.reference.as_ref() {
            Some(TweetReferenceItem::Quote(quoted)) => Some(quoted),
            Some(TweetReferenceItem::Repost(_)) | None => None,
        }
    }
}

impl From<XPostContent> for TweetItem {
    fn from(content: XPostContent) -> Self {
        Self {
            tweet_id: content.post_id,
            edit_root_id: content.post_id,
            timestamp: content.timestamp_ms.as_i64(),
            x_user_id: content.x_user_id,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            is_edited: false,
            text: TweetText::from_segments(content.text_segments),
            media: content
                .media
                .into_iter()
                .map(TweetMediaItem::from)
                .collect::<Vec<_>>()
                .into(),
            reference: None,
        }
    }
}

impl From<XPost> for TweetItem {
    fn from(post: XPost) -> Self {
        let edit_root_id = post.canonical_root_id();
        let is_edited = post.is_edited();
        let is_self_thread = post.is_self_thread;
        let is_backfill = post.is_backfill;
        let stage = post.stage.max(1);
        let mut item = Self::from(post.content);
        item.edit_root_id = edit_root_id;
        item.is_self_thread = is_self_thread;
        item.is_backfill = is_backfill;
        item.stage = stage;
        item.is_edited = is_edited;
        item.reference = post.reference.map(|reference| match reference {
            XPostReference::Repost(XRepostedPost { content, quote }) => {
                let mut inner = Self::from(content);
                inner.reference = quote.map(|q| TweetReferenceItem::Quote(Arc::new(Self::from(q))));
                TweetReferenceItem::Repost(Arc::new(inner))
            }
            XPostReference::Quote(quoted) => {
                TweetReferenceItem::Quote(Arc::new(Self::from(quoted)))
            }
        });
        item
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexedTweet {
    pub raw: Arc<TweetItem>,
    pub outer_post_id: u64,
    pub edit_root_id: u64,
    pub primary_post_id: u64,
    pub outer_user_id: u64,
    pub primary_user_id: u64,
    pub quote_post_id: Option<u64>,
    pub quote_user_id: Option<u64>,
    pub stage: u8,
    pub content_rev: u32,
    pub is_self_thread: bool,
    pub is_backfill: bool,
    pub is_edited: bool,
    pub is_repost: bool,
    pub has_quote: bool,
    pub has_media: bool,
    pub main_text_lower: SmolStr,
    pub quote_text_lower: SmolStr,
    pub link_urls_lower: Vec<SmolStr>,
    pub needs_tr_en: bool,
    pub needs_tr_zh: bool,
}

fn to_lowercase_smol_reuse(s: &SmolStr) -> SmolStr {
    let raw = s.as_str();
    if raw.is_empty() {
        return SmolStr::new_static("");
    }
    if raw.is_ascii() {
        if !raw.bytes().any(|b| b.is_ascii_uppercase()) {
            return s.clone();
        }
        if raw.len() <= 256 {
            let mut buf = [0u8; 256];
            for (dst, &b) in buf.iter_mut().zip(raw.as_bytes()) {
                *dst = b.to_ascii_lowercase();
            }
            if let Ok(lower) = std::str::from_utf8(&buf[..raw.len()]) {
                return SmolStr::new(lower);
            }
        }
        return SmolStr::new(raw.to_ascii_lowercase());
    }
    SmolStr::new(raw.to_lowercase())
}

impl IndexedTweet {
    pub fn from_post(post: XPost) -> Self {
        Self::from_post_with_rev(post, 1)
    }

    pub fn from_post_with_rev(post: XPost, content_rev: u32) -> Self {
        let mut indexed = Self::from_item(Arc::new(TweetItem::from(post)));
        indexed.content_rev = content_rev;
        indexed
    }

    pub fn from_item(raw: Arc<TweetItem>) -> Self {
        let (displayed, is_repost) = raw.displayed();
        let quoted = displayed.quoted();
        let has_quote = quoted.is_some();
        let has_media = !displayed.media.is_empty() || quoted.is_some_and(|q| !q.media.is_empty());
        let main_txt = displayed.text.text.as_str();
        let quote_txt = quoted.map(|q| q.text.text.as_str());
        let main_text_lower = to_lowercase_smol_reuse(&displayed.text.text);
        let quote_text_lower = quoted.map_or_else(
            || SmolStr::new_static(""),
            |q| to_lowercase_smol_reuse(&q.text.text),
        );
        let link_count = displayed.text.links.len() + quoted.map_or(0, |q| q.text.links.len());
        let link_urls_lower = if link_count == 0 {
            Vec::new()
        } else {
            let mut urls = Vec::with_capacity(link_count);
            for link in displayed.text.links.iter() {
                urls.push(to_lowercase_smol_reuse(&link.url));
            }
            if let Some(q) = quoted {
                for link in q.text.links.iter() {
                    urls.push(to_lowercase_smol_reuse(&link.url));
                }
            }
            urls
        };
        let (mut needs_tr_en, mut needs_tr_zh) = needs_translation_en_zh(main_txt);
        if let Some(q) = quote_txt
            && !(needs_tr_en && needs_tr_zh)
        {
            let (q_en, q_zh) = needs_translation_en_zh(q);
            needs_tr_en |= q_en;
            needs_tr_zh |= q_zh;
        }
        let edit_root_id = if raw.edit_root_id != 0 {
            raw.edit_root_id
        } else {
            raw.tweet_id
        };
        let stage = raw.stage.max(1);
        let is_self_thread = raw.is_self_thread;
        let is_backfill = raw.is_backfill;
        let is_edited =
            raw.is_edited || (raw.edit_root_id != 0 && raw.tweet_id != raw.edit_root_id);
        Self {
            outer_post_id: raw.tweet_id,
            edit_root_id,
            primary_post_id: displayed.tweet_id,
            outer_user_id: raw.x_user_id,
            primary_user_id: displayed.x_user_id,
            quote_post_id: quoted.map(|q| q.tweet_id),
            quote_user_id: quoted.map(|q| q.x_user_id),
            stage,
            content_rev: 1,
            is_self_thread,
            is_backfill,
            is_edited,
            is_repost,
            has_quote,
            has_media,
            main_text_lower,
            quote_text_lower,
            link_urls_lower,
            needs_tr_en,
            needs_tr_zh,
            raw,
        }
    }

    pub fn needs_translation_for(&self, target_lang: &str) -> bool {
        if target_lang.eq_ignore_ascii_case("zh") || target_lang.starts_with("zh-") {
            self.needs_tr_zh
        } else {
            self.needs_tr_en
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpanKind {
    Link,
    Highlight,
    LinkAndHighlight,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StyledTextRange {
    pub start: usize,
    pub end: usize,
    pub kind: SpanKind,
    pub url: Option<SmolStr>,
}

pub fn find_highlight_ranges(text: &str, needles_lower: &[SmolStr]) -> Vec<Range<usize>> {
    if text.is_empty() || needles_lower.is_empty() {
        return Vec::new();
    }

    if text.is_ascii() && needles_lower.iter().all(|n| n.is_ascii()) {
        let lower_bytes: Vec<u8> = text.bytes().map(|b| b.to_ascii_lowercase()).collect();
        let mut ranges = Vec::new();
        for needle in needles_lower {
            let n = needle.as_bytes();
            if n.is_empty() || n.len() > lower_bytes.len() {
                continue;
            }
            let mut offset = 0usize;
            while offset + n.len() <= lower_bytes.len() {
                if let Some(pos) = lower_bytes[offset..].windows(n.len()).position(|w| w == n) {
                    let start = offset + pos;
                    let end = start + n.len();
                    ranges.push(start..end);
                    offset = end;
                } else {
                    break;
                }
            }
        }
        return normalize_ranges(ranges);
    }

    let mut lower_buf = String::with_capacity(text.len());
    let mut char_map: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(text.chars().count());
    for (orig_start, ch) in text.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        let lower_start = lower_buf.len();
        for lch in ch.to_lowercase() {
            lower_buf.push(lch);
        }
        let lower_end = lower_buf.len();
        char_map.push((lower_start, lower_end, orig_start, orig_end));
    }

    let mut ranges = Vec::new();
    for needle in needles_lower {
        let n = needle.as_str();
        if n.is_empty() || n.len() > lower_buf.len() {
            continue;
        }
        let mut offset = 0usize;
        while offset + n.len() <= lower_buf.len() {
            if let Some(rel) = lower_buf[offset..].find(n) {
                let m_start = offset + rel;
                let m_end = m_start + n.len();
                if let Some(orig_range) = map_lower_span_to_orig(&char_map, m_start, m_end) {
                    ranges.push(orig_range);
                }
                offset = lower_buf.ceil_char_boundary(m_end);
            } else {
                break;
            }
        }
    }
    normalize_ranges(ranges)
}

fn map_lower_span_to_orig(
    char_map: &[(usize, usize, usize, usize)],
    m_start: usize,
    m_end: usize,
) -> Option<Range<usize>> {
    if m_start >= m_end || char_map.is_empty() {
        return None;
    }
    let first_idx = char_map.partition_point(|&(_, lower_end, _, _)| lower_end <= m_start);
    let last_idx = char_map.partition_point(|&(lower_start, _, _, _)| lower_start < m_end);
    let first = char_map.get(first_idx)?;
    let last = char_map.get(last_idx.saturating_sub(1))?;
    let orig_start = first.2;
    let orig_end = last.3;
    (orig_start < orig_end).then_some(orig_start..orig_end)
}

fn normalize_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_unstable_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
            continue;
        }
        merged.push(r);
    }
    merged
}

pub fn merge_links_and_highlights(
    text: &str,
    links: &[TweetTextLink],
    highlights: &[Range<usize>],
) -> Vec<StyledTextRange> {
    let text_len = text.len();
    if text_len == 0 || (links.is_empty() && highlights.is_empty()) {
        return Vec::new();
    }

    let mut clean_links: Vec<(usize, usize, &SmolStr)> = Vec::with_capacity(links.len());
    for link in links {
        let s = text.floor_char_boundary(link.range.start.min(text_len));
        let e = text.ceil_char_boundary(link.range.end.min(text_len));
        if s < e {
            clean_links.push((s, e, &link.url));
        }
    }

    let mut clean_highlights: Vec<(usize, usize)> = Vec::with_capacity(highlights.len());
    for hl in highlights {
        let s = text.floor_char_boundary(hl.start.min(text_len));
        let e = text.ceil_char_boundary(hl.end.min(text_len));
        if s < e {
            clean_highlights.push((s, e));
        }
    }

    if clean_links.is_empty() && clean_highlights.is_empty() {
        return Vec::new();
    }

    let mut boundaries: Vec<usize> =
        Vec::with_capacity((clean_links.len() + clean_highlights.len()) * 2);
    for (s, e, _) in &clean_links {
        boundaries.push(*s);
        boundaries.push(*e);
    }
    for (s, e) in &clean_highlights {
        boundaries.push(*s);
        boundaries.push(*e);
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out: Vec<StyledTextRange> = Vec::with_capacity(boundaries.len());
    for win in boundaries.windows(2) {
        let a = win[0];
        let b = win[1];
        if a >= b {
            continue;
        }
        let url = clean_links
            .iter()
            .find(|&&(ls, le, _)| ls <= a && b <= le)
            .map(|&(_, _, u)| u.clone());
        let is_hl = clean_highlights.iter().any(|&(hs, he)| hs <= a && b <= he);
        let kind = match (url.is_some(), is_hl) {
            (true, true) => SpanKind::LinkAndHighlight,
            (true, false) => SpanKind::Link,
            (false, true) => SpanKind::Highlight,
            (false, false) => continue,
        };
        if let Some(prev) = out.last_mut()
            && prev.end == a
            && prev.kind == kind
            && prev.url == url
        {
            prev.end = b;
        } else {
            out.push(StyledTextRange {
                start: a,
                end: b,
                kind,
                url,
            });
        }
    }
    out
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CompiledFilter {
    pub account_scope_all: bool,
    pub scoped_accounts: AHashSet<u64>,
    pub vip_accounts: AHashSet<u64>,
    pub muted_accounts: AHashSet<u64>,
    pub show_reposts: bool,
    pub show_quotes: bool,
    pub media_only: bool,
    pub vip_only: bool,
    pub highlight_needles: Vec<SmolStr>,
    pub discard_needles: Vec<SmolStr>,
    pub match_highlight_only: bool,
    pub search_needle: SmolStr,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TweetMatchInfo {
    pub is_vip: bool,
    pub has_keyword_hit: bool,
}

impl TweetMatchInfo {
    pub const fn is_priority(self) -> bool {
        self.is_vip || self.has_keyword_hit
    }

    pub const fn flash_tier(self) -> FlashTier {
        if self.is_priority() {
            FlashTier::Priority
        } else {
            FlashTier::Normal
        }
    }
}

impl CompiledFilter {
    pub fn from_config(config: &XFeedConfig, search_query: &str) -> Self {
        let (account_scope_all, scoped_accounts) = match &config.account_scope {
            crate::config::AccountScope::All => (true, AHashSet::new()),
            crate::config::AccountScope::Selected(ids) => {
                (false, ids.iter().copied().collect::<AHashSet<u64>>())
            }
        };
        let vip_accounts = config.vip_accounts.iter().copied().collect();
        let muted_accounts = config.muted_accounts.iter().copied().collect();
        let highlight_needles = config
            .highlight_keywords
            .iter()
            .map(|k| SmolStr::new(k.trim().to_lowercase()))
            .filter(|k| !k.is_empty())
            .collect();
        let discard_needles = config
            .discard_keywords
            .iter()
            .map(|k| SmolStr::new(k.trim().to_lowercase()))
            .filter(|k| !k.is_empty())
            .collect();
        let search_needle = SmolStr::new(search_query.trim().to_lowercase());
        Self {
            account_scope_all,
            scoped_accounts,
            vip_accounts,
            muted_accounts,
            show_reposts: config.content_mask.show_reposts(),
            show_quotes: config.content_mask.show_quotes(),
            media_only: config.content_mask.media_only(),
            vip_only: config.content_mask.vip_only(),
            highlight_needles,
            discard_needles,
            match_highlight_only: config.match_highlight_only,
            search_needle,
        }
    }

    pub fn set_search_query(&mut self, search_query: &str) {
        self.search_needle = SmolStr::new(search_query.trim().to_lowercase());
    }

    pub fn evaluate_tweet(
        &self,
        tweet: &IndexedTweet,
        profiles: &AHashMap<u64, Arc<AuthorProfile>>,
    ) -> Option<TweetMatchInfo> {
        if !self.account_scope_all
            && !self.scoped_accounts.contains(&tweet.outer_user_id)
            && !self.scoped_accounts.contains(&tweet.primary_user_id)
        {
            return None;
        }

        if self.muted_accounts.contains(&tweet.outer_user_id)
            || self.muted_accounts.contains(&tweet.primary_user_id)
        {
            return None;
        }

        if !self.show_reposts && tweet.is_repost {
            return None;
        }
        if !self.show_quotes && tweet.has_quote {
            return None;
        }
        if self.media_only && !tweet.has_media {
            return None;
        }

        let is_vip = self.vip_accounts.contains(&tweet.primary_user_id)
            || self.vip_accounts.contains(&tweet.outer_user_id);
        if self.vip_only && !is_vip {
            return None;
        }

        if self.discard_needles.is_empty()
            && self.highlight_needles.is_empty()
            && self.search_needle.is_empty()
        {
            return Some(TweetMatchInfo {
                is_vip,
                has_keyword_hit: false,
            });
        }

        let primary_profile = profiles.get(&tweet.primary_user_id).map(Arc::as_ref);
        let outer_profile = (tweet.outer_user_id != tweet.primary_user_id)
            .then(|| profiles.get(&tweet.outer_user_id).map(Arc::as_ref))
            .flatten();
        let quote_profile = tweet
            .quote_user_id
            .and_then(|qid| profiles.get(&qid).map(Arc::as_ref));

        if !self.discard_needles.is_empty()
            && any_needle_matches(
                &self.discard_needles,
                tweet,
                primary_profile,
                outer_profile,
                quote_profile,
            )
        {
            return None;
        }

        let has_keyword_hit = !self.highlight_needles.is_empty()
            && any_needle_matches(
                &self.highlight_needles,
                tweet,
                primary_profile,
                outer_profile,
                quote_profile,
            );
        if self.match_highlight_only && !self.highlight_needles.is_empty() && !has_keyword_hit {
            return None;
        }

        if !self.search_needle.is_empty()
            && !search_matches(
                self.search_needle.as_str(),
                tweet,
                primary_profile,
                outer_profile,
                quote_profile,
            )
        {
            return None;
        }

        Some(TweetMatchInfo {
            is_vip,
            has_keyword_hit,
        })
    }
}

fn any_needle_matches(
    needles: &[SmolStr],
    tweet: &IndexedTweet,
    primary_profile: Option<&AuthorProfile>,
    outer_profile: Option<&AuthorProfile>,
    quote_profile: Option<&AuthorProfile>,
) -> bool {
    needles.iter().any(|needle| {
        let n = needle.as_str();
        tweet.main_text_lower.contains(n)
            || tweet.quote_text_lower.contains(n)
            || profile_contains(primary_profile, n)
            || profile_contains(outer_profile, n)
            || profile_contains(quote_profile, n)
    })
}

fn search_matches(
    needle: &str,
    tweet: &IndexedTweet,
    primary_profile: Option<&AuthorProfile>,
    outer_profile: Option<&AuthorProfile>,
    quote_profile: Option<&AuthorProfile>,
) -> bool {
    if tweet.main_text_lower.contains(needle)
        || tweet.quote_text_lower.contains(needle)
        || profile_contains(primary_profile, needle)
        || profile_contains(outer_profile, needle)
        || profile_contains(quote_profile, needle)
    {
        return true;
    }
    tweet.link_urls_lower.iter().any(|url| url.contains(needle))
}

fn profile_contains(profile: Option<&AuthorProfile>, needle: &str) -> bool {
    profile
        .is_some_and(|p| p.username_lower.contains(needle) || p.display_name_lower.contains(needle))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PendingUnread {
    pub pending_ids: VecDeque<u64>,
    seen_ids: AHashSet<u64>,
    pub total: usize,
    pub priority_count: usize,
}

impl PendingUnread {
    pub fn push(&mut self, tweet_id: u64, is_priority: bool) {
        if !self.seen_ids.insert(tweet_id) {
            return;
        }
        self.pending_ids.push_back(tweet_id);
        self.total += 1;
        if is_priority {
            self.priority_count += 1;
        }
    }

    pub fn replace_id_if_present(&mut self, prev_id: u64, next_id: u64) {
        if prev_id == next_id || !self.seen_ids.remove(&prev_id) {
            return;
        }
        self.seen_ids.insert(next_id);
        if let Some(slot) = self.pending_ids.iter_mut().find(|id| **id == prev_id) {
            *slot = next_id;
        }
    }

    pub fn clear(&mut self) {
        self.pending_ids.clear();
        self.seen_ids.clear();
        self.total = 0;
        self.priority_count = 0;
    }

    pub const fn is_empty(&self) -> bool {
        self.total == 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VisibleRow {
    pub tweet_id: u64,
    pub match_info: TweetMatchInfo,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RowHeightKey {
    pub tweet_id: u64,
    pub width_px: u16,
    pub layout_mode: FeedLayoutMode,
    pub media_display: MediaDisplayMode,
    pub trans_rev: u32,
    pub content_rev: u32,
    pub is_priority: bool,
}

#[derive(Clone, Copy, Debug)]
struct CachedRowHeight {
    height: f32,
    exact: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RowHeightTable {
    cache: AHashMap<RowHeightKey, CachedRowHeight>,
    cached_widths: AHashSet<u16>,
    pub row_heights: Vec<f32>,
    pub row_offsets: Vec<f32>,
    row_exact: Vec<bool>,
    pub total_height: f32,
    version: u64,
}

pub struct VisibleMeasureArgs<'a> {
    pub rows: &'a [VisibleRow],
    pub posts: &'a AHashMap<u64, Arc<IndexedTweet>>,
    pub range: Range<usize>,
    pub first_visible_row_idx: usize,
    pub width: f32,
    pub layout_mode: FeedLayoutMode,
    pub media_display: MediaDisplayMode,
    pub translations: &'a TranslationCache,
    pub theme: &'a Theme,
}

impl RowHeightTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn version(&self) -> u64 {
        self.version
    }

    fn bump_version(&mut self) {
        self.version = self.version.wrapping_add(1).max(1);
    }

    pub fn width_px(width: f32) -> u16 {
        if !(width.is_finite() && width > 0.0) {
            return 0;
        }
        clamp_f32(width.round(), 0.0, 16_000.0) as u16
    }

    pub fn clear(&mut self) {
        self.cache.clear();
        self.cached_widths.clear();
        self.row_heights.clear();
        self.row_offsets.clear();
        self.row_exact.clear();
        self.total_height = 0.0;
        self.bump_version();
    }

    pub fn clear_layout_vectors(&mut self) {
        self.row_heights.clear();
        self.row_offsets.clear();
        self.row_exact.clear();
        self.total_height = 0.0;
        self.bump_version();
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    fn insert_cache_entry(
        &mut self,
        key: RowHeightKey,
        entry: CachedRowHeight,
        posts: &AHashMap<u64, Arc<IndexedTweet>>,
    ) {
        if self.cache.len() >= MAX_HEIGHT_CACHE_ENTRIES && !self.cache.contains_key(&key) {
            let active_w = key.width_px;
            self.cache
                .retain(|k, _| k.width_px == active_w && posts.contains_key(&k.tweet_id));
            self.cached_widths.clear();
            if !self.cache.is_empty() {
                self.cached_widths.insert(active_w);
            }
            if self.cache.len() >= MAX_HEIGHT_CACHE_ENTRIES {
                self.cache.clear();
                self.cached_widths.clear();
            }
        }
        self.cached_widths.insert(key.width_px);
        self.cache.insert(key, entry);
    }

    pub fn ensure_exact_prefix(&mut self, args: VisibleMeasureArgs<'_>, shaper: &mut TextShaper) {
        let VisibleMeasureArgs {
            rows,
            posts,
            range,
            width,
            layout_mode,
            media_display,
            translations,
            theme,
            ..
        } = args;
        let end = range.end.min(rows.len());
        let start = range.start.min(end);
        if start >= end {
            return;
        }
        let width_px = Self::width_px(width);
        let has_translations = !translations.is_empty();
        for row in &rows[start..end] {
            let Some(tweet) = posts.get(&row.tweet_id) else {
                continue;
            };
            let translation = if has_translations {
                translations.peek_current(tweet.primary_post_id)
            } else {
                None
            };
            let trans_rev = translation.map_or(0, |entry| entry.revision);
            let is_priority = row.match_info.is_priority();
            let key = RowHeightKey {
                tweet_id: row.tweet_id,
                width_px,
                layout_mode,
                media_display,
                trans_rev,
                content_rev: tweet.content_rev,
                is_priority,
            };
            if self.cache.get(&key).is_some_and(|c| c.exact) {
                continue;
            }
            let measured = measure_row_height(
                tweet,
                width,
                is_priority,
                layout_mode,
                media_display,
                translation,
                shaper,
                theme,
            );
            self.insert_cache_entry(
                key,
                CachedRowHeight {
                    height: measured,
                    exact: true,
                },
                posts,
            );
        }
    }

    pub fn rebuild_heights(
        &mut self,
        rows: &[VisibleRow],
        posts: &AHashMap<u64, Arc<IndexedTweet>>,
        width: f32,
        layout_mode: FeedLayoutMode,
        media_display: MediaDisplayMode,
        translations: &TranslationCache,
        _shaper: &mut TextShaper,
        theme: &Theme,
    ) {
        self.row_heights.clear();
        self.row_offsets.clear();
        self.row_exact.clear();
        self.row_heights.reserve(rows.len());
        self.row_offsets.reserve(rows.len());
        self.row_exact.reserve(rows.len());

        let width_px = Self::width_px(width);
        let probe_cache = self.cached_widths.contains(&width_px);
        let mut cursor_y = 0.0_f32;
        let has_translations = !translations.is_empty();
        let body_ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
        let body_fs = body_ts.font_size.0;
        let body_lh = body_ts.line_height;

        for row in rows {
            let mut tweet_opt: Option<&Arc<IndexedTweet>> = None;
            let translation = if has_translations {
                let tweet = posts.get(&row.tweet_id);
                tweet_opt = tweet;
                tweet.and_then(|t| translations.peek_current(t.primary_post_id))
            } else {
                None
            };
            let trans_rev = translation.map_or(0, |entry| entry.revision);
            let is_priority = row.match_info.is_priority();
            let content_rev = tweet_opt
                .or_else(|| posts.get(&row.tweet_id))
                .map_or(1, |t| {
                    tweet_opt = Some(t);
                    t.content_rev
                });
            let key = RowHeightKey {
                tweet_id: row.tweet_id,
                width_px,
                layout_mode,
                media_display,
                trans_rev,
                content_rev,
                is_priority,
            };
            let (h, exact) = if probe_cache && let Some(&cached) = self.cache.get(&key) {
                (cached.height, cached.exact)
            } else {
                let tweet = if has_translations {
                    tweet_opt
                } else {
                    posts.get(&row.tweet_id)
                };
                let estimated = tweet.map_or(68.0, |tweet| {
                    estimate_row_height(
                        tweet,
                        width,
                        layout_mode,
                        media_display,
                        translation,
                        body_fs,
                        body_lh,
                    )
                });
                self.insert_cache_entry(
                    key,
                    CachedRowHeight {
                        height: estimated,
                        exact: false,
                    },
                    posts,
                );
                (estimated, false)
            };
            self.row_offsets.push(cursor_y);
            self.row_heights.push(h);
            self.row_exact.push(exact);
            cursor_y += h;
        }
        self.total_height = cursor_y;
        self.bump_version();
    }

    pub fn measure_visible_range(
        &mut self,
        args: VisibleMeasureArgs<'_>,
        shaper: &mut TextShaper,
    ) -> (f32, bool) {
        let VisibleMeasureArgs {
            rows,
            posts,
            range,
            first_visible_row_idx,
            width,
            layout_mode,
            media_display,
            translations,
            theme,
        } = args;
        let end = range.end.min(rows.len()).min(self.row_heights.len());
        let start = range.start.min(end);
        if start >= end {
            return (0.0, false);
        }
        let width_px = Self::width_px(width);
        let has_translations = !translations.is_empty();
        let mut earliest_changed: Option<usize> = None;
        let mut scroll_delta = 0.0_f64;

        for row_idx in start..end {
            if self.row_exact.get(row_idx).copied().unwrap_or(false) {
                continue;
            }
            let row = &rows[row_idx];
            let Some(tweet) = posts.get(&row.tweet_id) else {
                continue;
            };
            let translation = if has_translations {
                translations.peek_current(tweet.primary_post_id)
            } else {
                None
            };
            let trans_rev = translation.map_or(0, |entry| entry.revision);
            let is_priority = row.match_info.is_priority();
            let key = RowHeightKey {
                tweet_id: row.tweet_id,
                width_px,
                layout_mode,
                media_display,
                trans_rev,
                content_rev: tweet.content_rev,
                is_priority,
            };
            let exact_h = if let Some(&cached) = self.cache.get(&key)
                && cached.exact
            {
                cached.height
            } else {
                let measured = measure_row_height(
                    tweet,
                    width,
                    is_priority,
                    layout_mode,
                    media_display,
                    translation,
                    shaper,
                    theme,
                );
                self.insert_cache_entry(
                    key,
                    CachedRowHeight {
                        height: measured,
                        exact: true,
                    },
                    posts,
                );
                measured
            };
            if let Some(exact_slot) = self.row_exact.get_mut(row_idx) {
                *exact_slot = true;
            }
            let old_h = self.row_heights[row_idx];
            let sanitized = if exact_h.is_finite() {
                exact_h.max(24.0)
            } else {
                old_h
            };
            if (sanitized - old_h).abs() > 1e-3 {
                self.row_heights[row_idx] = sanitized;
                if row_idx < first_visible_row_idx {
                    let old_clean = if old_h.is_finite() && old_h >= 0.0 {
                        old_h
                    } else {
                        0.0
                    };
                    scroll_delta += f64::from(sanitized) - f64::from(old_clean);
                }
                earliest_changed = Some(earliest_changed.map_or(row_idx, |prev| prev.min(row_idx)));
            }
        }

        if let Some(start_idx) = earliest_changed {
            let mut cursor = self.row_offsets[start_idx];
            if !(cursor.is_finite() && cursor >= 0.0) {
                cursor = 0.0;
            }
            for idx in start_idx..self.row_heights.len() {
                self.row_offsets[idx] = cursor;
                let h = self.row_heights[idx];
                cursor += if h.is_finite() && h >= 0.0 { h } else { 0.0 };
            }
            self.total_height = cursor;
            self.bump_version();
            let delta = if scroll_delta.is_finite() {
                scroll_delta as f32
            } else {
                0.0
            };
            (delta, true)
        } else {
            (0.0, false)
        }
    }

    pub fn visible_range(&self, scroll_y: f32, viewport_h: f32, overscan: usize) -> Range<usize> {
        let n = self.row_heights.len();
        if n == 0 {
            return 0..0;
        }
        let clamped_scroll = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let mut first = self
            .row_offsets
            .partition_point(|&y| y <= clamped_scroll)
            .saturating_sub(1);
        if first < n && self.row_offsets[first] + self.row_heights[first] <= clamped_scroll {
            first += 1;
        }
        let end_y = clamped_scroll + viewport_h.max(0.0);
        let last_excl = self.row_offsets.partition_point(|&y| y < end_y);
        first.saturating_sub(overscan)..last_excl.saturating_add(overscan).min(n)
    }

    pub fn update_single_row_height(&mut self, row_idx: usize, new_h: f32) -> f32 {
        let Some(old_h) = self.row_heights.get_mut(row_idx) else {
            return 0.0;
        };
        if let Some(exact_slot) = self.row_exact.get_mut(row_idx) {
            *exact_slot = true;
        }
        let sanitized = if new_h.is_finite() {
            new_h.max(24.0)
        } else {
            *old_h
        };
        let delta_h = sanitized - *old_h;
        if delta_h.abs() < 1e-4 {
            return 0.0;
        }
        *old_h = sanitized;
        for offset in self.row_offsets.iter_mut().skip(row_idx + 1) {
            *offset += delta_h;
        }
        self.total_height = (self.total_height + delta_h).max(0.0);
        self.bump_version();
        delta_h
    }

    pub fn update_single_row_height_for_key(
        &mut self,
        row_idx: usize,
        new_h: f32,
        key: RowHeightKey,
        prev_tweet_id: Option<u64>,
    ) -> f32 {
        if let Some(prev_id) = prev_tweet_id
            && prev_id != key.tweet_id
        {
            self.cache.retain(|k, _| k.tweet_id != prev_id);
        }
        self.cache
            .retain(|k, _| !(k.tweet_id == key.tweet_id && k.content_rev != key.content_rev));

        let Some(old_h) = self.row_heights.get(row_idx).copied() else {
            return 0.0;
        };
        let sanitized = if new_h.is_finite() {
            new_h.max(24.0)
        } else {
            old_h
        };
        if self.cache.len() >= MAX_HEIGHT_CACHE_ENTRIES && !self.cache.contains_key(&key) {
            self.cache.retain(|k, _| k.width_px == key.width_px);
            self.cached_widths.clear();
            if self.cache.len() >= MAX_HEIGHT_CACHE_ENTRIES {
                self.cache.clear();
            }
        }
        self.cached_widths.insert(key.width_px);
        self.cache.insert(
            key,
            CachedRowHeight {
                height: sanitized,
                exact: true,
            },
        );
        self.update_single_row_height(row_idx, sanitized)
    }
}

fn estimate_wrapped_text_height(
    text: &str,
    avail_w: f32,
    font_size_px: f32,
    line_height: f32,
    max_lines: Option<usize>,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let clean_w = if avail_w.is_finite() {
        avail_w.max(font_size_px * 4.0)
    } else {
        140.0
    };
    let line_px = (font_size_px * line_height).max(font_size_px);
    let space_w = font_size_px * 0.30;
    let ascii_w = font_size_px * 0.58;
    let mut lines = 1usize;
    let mut line_w = 0.0_f32;
    let cap = max_lines.unwrap_or(usize::MAX);

    for (line_idx, raw_line) in text.split('\n').enumerate() {
        if line_idx > 0 {
            lines += 1;
            if lines >= cap {
                return (cap as f32) * line_px;
            }
            line_w = 0.0;
        }
        let mut first_word = true;
        for word in raw_line.split_whitespace() {
            let word_w = if word.is_ascii() {
                word.len() as f32 * ascii_w
            } else {
                let mut acc = 0.0_f32;
                for ch in word.chars() {
                    acc += if ch.is_ascii() {
                        ascii_w
                    } else if matches!(
                        ch,
                        '\u{3400}'..='\u{4DBF}'
                            | '\u{4E00}'..='\u{9FFF}'
                            | '\u{F900}'..='\u{FAFF}'
                    ) {
                        font_size_px * 1.04
                    } else {
                        font_size_px * 0.85
                    };
                }
                acc
            };
            if !first_word {
                if line_w + space_w + word_w <= clean_w {
                    line_w += space_w + word_w;
                    continue;
                }
                lines += 1;
                if lines >= cap {
                    return (cap as f32) * line_px;
                }
            }
            first_word = false;
            if word_w <= clean_w {
                line_w = word_w;
            } else {
                let extra = (word_w / clean_w).ceil().max(1.0) as usize;
                lines = lines.saturating_add(extra.saturating_sub(1));
                if lines >= cap {
                    return (cap as f32) * line_px;
                }
                line_w = word_w % clean_w;
            }
        }
    }
    (lines.min(cap) as f32) * line_px
}

fn estimate_translation_height(
    translation: Option<&TranslationEntry>,
    width: f32,
    font_size_px: f32,
    line_height: f32,
) -> f32 {
    let Some(entry) = translation else {
        return 0.0;
    };
    match &entry.status {
        TranslationStatus::Loading | TranslationStatus::Failed(_) => 24.0,
        TranslationStatus::Ready { main, quote } => {
            if entry.collapsed {
                return 22.0;
            }
            let mut h = 18.0;
            if !main.is_empty() {
                h += estimate_wrapped_text_height(
                    main.as_str(),
                    width,
                    font_size_px,
                    line_height,
                    None,
                );
            }
            if let Some(q) = quote
                && !q.is_empty()
            {
                h += 4.0
                    + estimate_wrapped_text_height(
                        q.as_str(),
                        width,
                        font_size_px,
                        line_height,
                        None,
                    );
            }
            h + 10.0
        }
    }
}

pub fn estimate_row_height(
    tweet: &IndexedTweet,
    width: f32,
    layout_mode: FeedLayoutMode,
    media_display: MediaDisplayMode,
    translation: Option<&TranslationEntry>,
    body_fs: f32,
    body_lh: f32,
) -> f32 {
    let avail_w = width.max(220.0);
    let (displayed, reposted) = tweet.raw.displayed();
    match layout_mode {
        FeedLayoutMode::CompactWire => {
            let text_w = (avail_w - 32.0).max(140.0);
            let text_h = estimate_wrapped_text_height(
                displayed.text.text.as_str(),
                text_w,
                body_fs,
                body_lh,
                Some(2),
            );
            let trans_h = estimate_translation_height(translation, text_w, body_fs, body_lh);
            let badges_h = if reposted || tweet.has_quote || tweet.has_media {
                18.0
            } else {
                0.0
            };
            (12.0 + 20.0 + text_h + badges_h + trans_h + 6.0).max(46.0)
        }
        FeedLayoutMode::Card => {
            let avatar_size = if avail_w < NARROW_CARD_BREAKPOINT_PX {
                COMPACT_AVATAR_SIZE_PX
            } else {
                AVATAR_SIZE_PX
            };
            let content_w = (avail_w - avatar_size - 40.0).max(140.0);
            let mut col_h = 20.0;

            if !displayed.text.is_empty() {
                col_h += 5.0
                    + estimate_wrapped_text_height(
                        displayed.text.text.as_str(),
                        content_w,
                        body_fs,
                        body_lh,
                        None,
                    );
            }

            let trans_h = estimate_translation_height(translation, content_w, body_fs, body_lh);
            if trans_h > 0.0 {
                col_h += 5.0 + trans_h;
            }

            if !displayed.media.is_empty() {
                col_h +=
                    6.0 + measure_media_block_height(displayed.media.len(), media_display, false);
            }

            if let Some(quoted) = displayed.quoted() {
                let quote_w = (content_w - QUOTE_AVATAR_SIZE_PX - 26.0).max(100.0);
                let mut q_h = 16.0 + 18.0;
                if !quoted.text.is_empty() {
                    q_h += 4.0
                        + estimate_wrapped_text_height(
                            quoted.text.text.as_str(),
                            quote_w,
                            body_fs,
                            body_lh,
                            None,
                        );
                }
                if !quoted.media.is_empty() {
                    q_h +=
                        6.0 + measure_media_block_height(quoted.media.len(), media_display, true);
                }
                col_h += 6.0 + q_h.max(40.0);
            }

            col_h += 26.0;
            let body_h = col_h.max(avatar_size);
            let repost_h = if reposted { 22.0 } else { 0.0 };
            (20.0 + repost_h + body_h + 1.0).max(68.0)
        }
    }
}

pub fn measure_row_height(
    tweet: &IndexedTweet,
    width: f32,
    _is_priority: bool,
    layout_mode: FeedLayoutMode,
    media_display: MediaDisplayMode,
    translation: Option<&TranslationEntry>,
    shaper: &mut TextShaper,
    theme: &Theme,
) -> f32 {
    let avail_w = width.max(220.0);
    let (displayed, reposted) = tweet.raw.displayed();
    let mut body_style = theme.text_style(TextRole::Body, theme.palette.text_primary);
    body_style.wrap = TextWrap::Word;

    match layout_mode {
        FeedLayoutMode::CompactWire => {
            let text_w = (avail_w - 32.0).max(140.0);
            let mut wire_style = body_style.clone();
            wire_style.max_lines = Some(2);
            let text_h = if displayed.text.is_empty() {
                0.0
            } else {
                shaper
                    .shape(displayed.text.text.as_str(), &[], &wire_style, Some(text_w))
                    .height
            };
            let trans_h = measure_translation_height(translation, text_w, shaper, theme);
            let badges_h = if reposted || tweet.has_quote || tweet.has_media {
                18.0
            } else {
                0.0
            };
            (12.0 + 20.0 + text_h + badges_h + trans_h + 6.0).max(46.0)
        }
        FeedLayoutMode::Card => {
            let avatar_size = if avail_w < NARROW_CARD_BREAKPOINT_PX {
                COMPACT_AVATAR_SIZE_PX
            } else {
                AVATAR_SIZE_PX
            };
            let content_w = (avail_w - avatar_size - 40.0).max(140.0);
            let mut col_h = 20.0;

            if !displayed.text.is_empty() {
                let shaped = shaper.shape(
                    displayed.text.text.as_str(),
                    &[],
                    &body_style,
                    Some(content_w),
                );
                col_h += 5.0 + shaped.height;
            }

            let trans_h = measure_translation_height(translation, content_w, shaper, theme);
            if trans_h > 0.0 {
                col_h += 5.0 + trans_h;
            }

            if !displayed.media.is_empty() {
                col_h +=
                    6.0 + measure_media_block_height(displayed.media.len(), media_display, false);
            }

            if let Some(quoted) = displayed.quoted() {
                let quote_w = (content_w - QUOTE_AVATAR_SIZE_PX - 26.0).max(100.0);
                let mut q_h = 16.0 + 18.0;
                if !quoted.text.is_empty() {
                    let q_shaped =
                        shaper.shape(quoted.text.text.as_str(), &[], &body_style, Some(quote_w));
                    q_h += 4.0 + q_shaped.height;
                }
                if !quoted.media.is_empty() {
                    q_h +=
                        6.0 + measure_media_block_height(quoted.media.len(), media_display, true);
                }
                col_h += 6.0 + q_h.max(40.0);
            }

            col_h += 26.0;
            let body_h = col_h.max(avatar_size);
            let repost_h = if reposted { 22.0 } else { 0.0 };
            (20.0 + repost_h + body_h + 1.0).max(68.0)
        }
    }
}

fn measure_translation_height(
    translation: Option<&TranslationEntry>,
    width: f32,
    shaper: &mut TextShaper,
    theme: &Theme,
) -> f32 {
    let Some(entry) = translation else {
        return 0.0;
    };
    match &entry.status {
        TranslationStatus::Loading | TranslationStatus::Failed(_) => 24.0,
        TranslationStatus::Ready { main, quote } => {
            if entry.collapsed {
                return 22.0;
            }
            let mut style = theme.text_style(TextRole::Body, theme.palette.text_secondary);
            style.wrap = TextWrap::Word;
            let mut h = 18.0;
            if !main.is_empty() {
                h += shaper.shape(main.as_str(), &[], &style, Some(width)).height;
            }
            if let Some(q) = quote
                && !q.is_empty()
            {
                h += 4.0 + shaper.shape(q.as_str(), &[], &style, Some(width)).height;
            }
            h + 10.0
        }
    }
}

fn measure_media_block_height(
    media_count: usize,
    media_display: MediaDisplayMode,
    in_quote: bool,
) -> f32 {
    let count = media_count.min(4);
    if count == 0 {
        return 0.0;
    }
    if media_display == MediaDisplayMode::Collapsed {
        return 24.0;
    }
    let base_h: f32 = if in_quote { 116.0 } else { 156.0 };
    match count {
        1 => base_h,
        2 => (base_h * 0.85).max(96.0),
        _ => {
            let tile_h = (base_h * 0.62).max(84.0);
            tile_h * 2.0 + 6.0
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PostIngestOutcome {
    IgnoredDuplicateOrStale,
    UpdatedInPlace {
        prev_outer_post_id: u64,
        next_outer_post_id: u64,
        prev_primary_post_id: u64,
        next_primary_post_id: u64,
        edit_root_id: u64,
        content_rev: u32,
        visible_row_index: Option<usize>,
        filter_membership_changed: bool,
    },
    InsertedNew {
        outer_post_id: u64,
        edit_root_id: u64,
        is_backfill: bool,
        matches_filter: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UpdatedInPlaceInfo {
    pub prev_outer_post_id: u64,
    pub next_outer_post_id: u64,
    pub prev_primary_post_id: u64,
    pub next_primary_post_id: u64,
    pub edit_root_id: u64,
    pub content_rev: u32,
    pub visible_row_index: Option<usize>,
    pub filter_membership_changed: bool,
    pub text_changed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct BatchIngestOutcome {
    pub inserted_ids: Vec<(u64, TweetMatchInfo)>,
    pub inserted_backfill_ids: Vec<(u64, u64, TweetMatchInfo)>,
    pub silent_backfill_roots: Vec<u64>,
    pub updated_in_place: Vec<UpdatedInPlaceInfo>,
    pub visible_changed: bool,
    pub profiles_changed: bool,
}

struct UpsertRingResult {
    outcome: PostIngestOutcome,
    evicted_from_visible: bool,
    text_changed: bool,
    match_info: Option<TweetMatchInfo>,
    indexed: Option<Arc<IndexedTweet>>,
    authors_changed: bool,
}

#[derive(Clone, Debug)]
pub struct XFeedEngine {
    pub all_posts: VecDeque<Arc<IndexedTweet>>,
    pub edit_root_to_post: AHashMap<u64, u64>,
    pub posts_by_id: AHashMap<u64, Arc<IndexedTweet>>,
    pub profiles: AHashMap<u64, Arc<AuthorProfile>>,
    author_post_counts: AHashMap<u64, u32>,
    pending_profiles: VecDeque<u64>,
    pub visible_rows: Vec<VisibleRow>,
    pub pending_unread: PendingUnread,
    deferred_backfill: bool,
    pub height_table: RowHeightTable,
}

impl Default for XFeedEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl XFeedEngine {
    pub fn new() -> Self {
        Self {
            all_posts: VecDeque::with_capacity(MAX_TWEETS),
            edit_root_to_post: AHashMap::with_capacity(MAX_TWEETS),
            posts_by_id: AHashMap::with_capacity(MAX_TWEETS),
            profiles: AHashMap::with_capacity(MAX_TWEETS * MAX_TWEET_AUTHORS),
            author_post_counts: AHashMap::with_capacity(MAX_TWEETS * MAX_TWEET_AUTHORS),
            pending_profiles: VecDeque::with_capacity(MAX_TWEET_AUTHORS),
            visible_rows: Vec::with_capacity(MAX_TWEETS),
            pending_unread: PendingUnread::default(),
            deferred_backfill: false,
            height_table: RowHeightTable::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.all_posts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all_posts.is_empty()
    }

    pub fn visible_len(&self) -> usize {
        self.visible_rows.len()
    }

    pub fn visible_is_empty(&self) -> bool {
        self.visible_rows.is_empty()
    }

    pub fn clear(&mut self) {
        self.all_posts.clear();
        self.edit_root_to_post.clear();
        self.posts_by_id.clear();
        self.profiles.clear();
        self.author_post_counts.clear();
        self.pending_profiles.clear();
        self.visible_rows.clear();
        self.pending_unread.clear();
        self.deferred_backfill = false;
        self.height_table.clear();
    }

    pub fn from_warm(
        tweets: Vec<Arc<TweetItem>>,
        profiles: AHashMap<u64, Arc<AuthorProfile>>,
        filter: &CompiledFilter,
    ) -> Self {
        let mut engine = Self::new();
        engine.profiles = profiles;
        for item in tweets.into_iter().take(MAX_TWEETS) {
            let _ = engine.push_item_ring_cold(Arc::new(IndexedTweet::from_item(item)));
        }
        let _ = engine.prune_profiles();
        engine.rebuild_visible(filter);
        engine
    }

    pub fn to_warm_tweets(&self) -> Vec<Arc<TweetItem>> {
        self.all_posts
            .iter()
            .map(|indexed| Arc::clone(&indexed.raw))
            .collect()
    }

    pub fn profiles_clone(&self) -> AHashMap<u64, Arc<AuthorProfile>> {
        self.profiles.clone()
    }

    pub fn author(&self, x_user_id: u64) -> Cow<'_, AuthorProfile> {
        match self.profiles.get(&x_user_id) {
            Some(profile) => Cow::Borrowed(profile.as_ref()),
            None => Cow::Owned(AuthorProfile::fallback(x_user_id)),
        }
    }

    pub fn author_ref(&self, x_user_id: u64) -> Option<&AuthorProfile> {
        self.profiles.get(&x_user_id).map(Arc::as_ref)
    }

    pub fn post(&self, tweet_id: u64) -> Option<&Arc<IndexedTweet>> {
        self.posts_by_id.get(&tweet_id)
    }

    pub fn accept_live_events(
        &mut self,
        events: Vec<XFeedEvent>,
        filter: &CompiledFilter,
        is_frozen: bool,
    ) -> BatchIngestOutcome {
        if events.is_empty() {
            return BatchIngestOutcome::default();
        }
        let mut posts = Vec::new();
        let mut profiles = Vec::new();
        for event in events {
            match event {
                XFeedEvent::Profile(profile) => profiles.push(profile),
                XFeedEvent::Post {
                    post,
                    profiles: post_profiles,
                } => {
                    posts.push(post);
                    profiles.extend(post_profiles);
                }
            }
        }
        if posts.is_empty() {
            let mut profiles_changed = false;
            for profile in profiles {
                if self.upsert_profile(profile) {
                    profiles_changed = true;
                }
            }
            let mut visible_changed = false;
            if profiles_changed && !is_frozen {
                self.rebuild_visible(filter);
                visible_changed = true;
            }
            return BatchIngestOutcome {
                visible_changed,
                profiles_changed,
                ..BatchIngestOutcome::default()
            };
        }
        self.accept_batch(XPostsBatch { posts, profiles }, filter, is_frozen, true)
    }

    pub fn accept_batch(
        &mut self,
        batch: XPostsBatch,
        filter: &CompiledFilter,
        is_frozen: bool,
        live: bool,
    ) -> BatchIngestOutcome {
        let mut outcome = BatchIngestOutcome::default();
        let mut existing_profile_changed = false;
        let had_batch_profiles = !batch.profiles.is_empty();

        for profile in batch.profiles {
            let had_author = self.author_post_counts.contains_key(&profile.x_user_id);
            if self.upsert_profile(profile) {
                outcome.profiles_changed = true;
                if had_author {
                    existing_profile_changed = true;
                }
            }
        }

        if live && existing_profile_changed && !is_frozen {
            self.rebuild_visible(filter);
            outcome.visible_changed = true;
        }

        let mut any_inserted = false;
        let mut any_updated = false;
        let mut evicted_visible = false;
        let mut authors_changed = had_batch_profiles || !self.pending_profiles.is_empty();
        let mut inserted_for_batch: Vec<Arc<IndexedTweet>> = if !live {
            Vec::with_capacity(batch.posts.len())
        } else {
            Vec::new()
        };

        for post in batch.posts {
            let res = self.upsert_post_ring(post, filter, is_frozen, live);
            if res.evicted_from_visible {
                evicted_visible = true;
            }
            if res.authors_changed {
                authors_changed = true;
            }
            let text_changed = res.text_changed;
            let match_info_opt = res.match_info;
            let item_opt = res.indexed;
            match res.outcome {
                PostIngestOutcome::IgnoredDuplicateOrStale => {}
                PostIngestOutcome::UpdatedInPlace {
                    prev_outer_post_id,
                    next_outer_post_id,
                    prev_primary_post_id,
                    next_primary_post_id,
                    edit_root_id,
                    content_rev,
                    visible_row_index,
                    filter_membership_changed,
                } => {
                    any_updated = true;
                    if live {
                        if prev_outer_post_id != next_outer_post_id {
                            for item in &mut outcome.inserted_ids {
                                if item.0 == prev_outer_post_id {
                                    item.0 = next_outer_post_id;
                                    if let Some(info) = match_info_opt {
                                        item.1 = info;
                                    }
                                }
                            }
                            for item in &mut outcome.inserted_backfill_ids {
                                if item.0 == prev_outer_post_id {
                                    item.0 = next_outer_post_id;
                                    if let Some(info) = match_info_opt {
                                        item.2 = info;
                                    }
                                }
                            }
                        }
                        if filter_membership_changed {
                            outcome.visible_changed = true;
                        }
                        outcome.updated_in_place.push(UpdatedInPlaceInfo {
                            prev_outer_post_id,
                            next_outer_post_id,
                            prev_primary_post_id,
                            next_primary_post_id,
                            edit_root_id,
                            content_rev,
                            visible_row_index,
                            filter_membership_changed,
                            text_changed,
                        });
                    } else {
                        if prev_outer_post_id != next_outer_post_id
                            && let Some(next_indexed) = item_opt
                        {
                            for item in &mut inserted_for_batch {
                                if item.outer_post_id == prev_outer_post_id {
                                    *item = Arc::clone(&next_indexed);
                                }
                            }
                        }
                        outcome.updated_in_place.push(UpdatedInPlaceInfo {
                            prev_outer_post_id,
                            next_outer_post_id,
                            prev_primary_post_id,
                            next_primary_post_id,
                            edit_root_id,
                            content_rev,
                            visible_row_index,
                            filter_membership_changed,
                            text_changed,
                        });
                    }
                }
                PostIngestOutcome::InsertedNew {
                    outer_post_id,
                    edit_root_id,
                    is_backfill,
                    matches_filter,
                } => {
                    any_inserted = true;
                    if !live {
                        if let Some(indexed) = item_opt {
                            inserted_for_batch.push(indexed);
                        }
                    } else if is_backfill {
                        outcome.silent_backfill_roots.push(edit_root_id);
                        if matches_filter && let Some(match_info) = match_info_opt {
                            outcome.inserted_backfill_ids.push((
                                outer_post_id,
                                edit_root_id,
                                match_info,
                            ));
                            if is_frozen {
                                self.deferred_backfill = true;
                            } else if let Some(indexed) = item_opt {
                                self.insert_visible_sorted(&indexed, match_info);
                                outcome.visible_changed = true;
                            }
                        }
                    } else if matches_filter && let Some(match_info) = match_info_opt {
                        outcome.inserted_ids.push((outer_post_id, match_info));
                        if is_frozen {
                            self.pending_unread
                                .push(outer_post_id, match_info.is_priority());
                        } else if let Some(indexed) = item_opt {
                            self.insert_visible_sorted(&indexed, match_info);
                            outcome.visible_changed = true;
                        }
                    }
                }
            }
        }

        if authors_changed && self.prune_profiles() {
            outcome.profiles_changed = true;
        }

        if !live {
            if any_inserted || any_updated || outcome.profiles_changed || evicted_visible {
                self.rebuild_visible(filter);
                outcome.visible_changed = true;
            }
            if !evicted_visible && !any_updated && inserted_for_batch.len() == self.all_posts.len()
            {
                outcome.inserted_ids.reserve(self.visible_rows.len());
                for row in &self.visible_rows {
                    outcome.inserted_ids.push((row.tweet_id, row.match_info));
                }
            } else {
                for tweet in inserted_for_batch {
                    if let Some(current) = self
                        .edit_root_to_post
                        .get(&tweet.edit_root_id)
                        .and_then(|id| self.posts_by_id.get(id))
                        && let Some(match_info) = filter.evaluate_tweet(current, &self.profiles)
                    {
                        outcome
                            .inserted_ids
                            .push((current.outer_post_id, match_info));
                    }
                }
            }
            return outcome;
        }

        if evicted_visible {
            outcome.visible_changed = true;
        }

        outcome
    }

    pub fn accept_live_event(
        &mut self,
        event: XFeedEvent,
        filter: &CompiledFilter,
        is_frozen: bool,
    ) -> BatchIngestOutcome {
        match event {
            XFeedEvent::Profile(profile) => {
                let profiles_changed = self.upsert_profile(profile);
                let mut visible_changed = false;
                if profiles_changed {
                    if is_frozen {
                        self.deferred_backfill = true;
                    } else {
                        self.rebuild_visible(filter);
                        visible_changed = true;
                    }
                }
                BatchIngestOutcome {
                    visible_changed,
                    profiles_changed,
                    ..BatchIngestOutcome::default()
                }
            }
            XFeedEvent::Post { post, profiles } => self.accept_batch(
                XPostsBatch {
                    posts: vec![post],
                    profiles,
                },
                filter,
                is_frozen,
                true,
            ),
        }
    }

    pub fn rebuild_visible(&mut self, filter: &CompiledFilter) {
        self.visible_rows.clear();
        self.pending_unread.clear();
        self.deferred_backfill = false;
        for tweet in &self.all_posts {
            if let Some(match_info) = filter.evaluate_tweet(tweet, &self.profiles) {
                self.visible_rows.push(VisibleRow {
                    tweet_id: tweet.outer_post_id,
                    match_info,
                });
            }
        }
    }

    pub fn flush_pending(&mut self, filter: &CompiledFilter) -> Vec<(u64, FlashTier)> {
        if self.pending_unread.is_empty() {
            if self.deferred_backfill {
                self.rebuild_visible(filter);
            }
            return Vec::new();
        }
        let mut flushed = Vec::with_capacity(self.pending_unread.total);
        let pending_ids: Vec<u64> = self.pending_unread.pending_ids.drain(..).collect();
        self.pending_unread.clear();
        self.rebuild_visible(filter);

        let visible_map: AHashMap<u64, TweetMatchInfo> = self
            .visible_rows
            .iter()
            .map(|r| (r.tweet_id, r.match_info))
            .collect();
        for id in pending_ids {
            if let Some(info) = visible_map.get(&id) {
                flushed.push((id, info.flash_tier()));
            }
        }
        flushed
    }

    fn push_item_ring_cold(&mut self, item: Arc<IndexedTweet>) -> bool {
        if self.edit_root_to_post.contains_key(&item.edit_root_id) {
            return false;
        }
        let insertion = self
            .all_posts
            .binary_search_by(|current| compare_tweet_desc(&current.raw, &item.raw))
            .unwrap_or_else(|idx| idx);
        if self.all_posts.len() == MAX_TWEETS && insertion >= MAX_TWEETS {
            return false;
        }
        if self.all_posts.len() == MAX_TWEETS
            && let Some(evicted) = self.all_posts.pop_back()
        {
            self.edit_root_to_post.remove(&evicted.edit_root_id);
            self.posts_by_id.remove(&evicted.outer_post_id);
            decrement_author_counts(&mut self.author_post_counts, &evicted);
        }
        self.edit_root_to_post
            .insert(item.edit_root_id, item.outer_post_id);
        self.posts_by_id
            .insert(item.outer_post_id, Arc::clone(&item));
        increment_author_counts(&mut self.author_post_counts, &item);
        if insertion >= self.all_posts.len() {
            self.all_posts.push_back(item);
        } else {
            self.all_posts.insert(insertion, item);
        }
        true
    }

    fn upsert_post_ring(
        &mut self,
        post: XPost,
        filter: &CompiledFilter,
        is_frozen: bool,
        update_visible: bool,
    ) -> UpsertRingResult {
        let incoming_outer_id = post.content.post_id;
        let incoming_root_id = post.canonical_root_id();
        let incoming_stage = post.stage.max(1);

        if let Some(&existing_outer_id) = self.edit_root_to_post.get(&incoming_root_id)
            && let Some(existing_ref) = self.posts_by_id.get(&existing_outer_id)
        {
            if incoming_outer_id < existing_ref.outer_post_id
                || (incoming_outer_id == existing_ref.outer_post_id
                    && incoming_stage <= existing_ref.stage)
            {
                return UpsertRingResult {
                    outcome: PostIngestOutcome::IgnoredDuplicateOrStale,
                    evicted_from_visible: false,
                    text_changed: false,
                    match_info: None,
                    indexed: None,
                    authors_changed: false,
                };
            }
            let existing = Arc::clone(existing_ref);
            let prev_outer_post_id = existing.outer_post_id;
            let prev_primary_post_id = existing.primary_post_id;
            let next_rev = existing.content_rev.saturating_add(1).max(2);
            let next_arc = Arc::new(IndexedTweet::from_post_with_rev(post, next_rev));
            let next_outer_post_id = next_arc.outer_post_id;
            let next_primary_post_id = next_arc.primary_post_id;
            let (old_disp, _) = existing.raw.displayed();
            let (new_disp, _) = next_arc.raw.displayed();
            let text_changed = old_disp.text.text != new_disp.text.text
                || old_disp.quoted().map(|q| &q.text.text)
                    != new_disp.quoted().map(|q| &q.text.text);

            let old_idx = self
                .all_posts
                .binary_search_by(|current| compare_tweet_desc(&current.raw, &existing.raw))
                .ok()
                .or_else(|| {
                    self.all_posts
                        .iter()
                        .position(|current| current.outer_post_id == prev_outer_post_id)
                });
            let vis_idx = if update_visible {
                if let Some(i) = old_idx
                    && self
                        .visible_rows
                        .get(i)
                        .is_some_and(|r| r.tweet_id == prev_outer_post_id)
                {
                    Some(i)
                } else {
                    self.visible_rows
                        .binary_search_by(|r| match self.posts_by_id.get(&r.tweet_id) {
                            Some(other) => compare_tweet_desc(&other.raw, &existing.raw),
                            None => Ordering::Less,
                        })
                        .ok()
                        .filter(|&i| self.visible_rows[i].tweet_id == prev_outer_post_id)
                        .or_else(|| {
                            self.visible_rows
                                .iter()
                                .position(|r| r.tweet_id == prev_outer_post_id)
                        })
                }
            } else {
                None
            };

            if let Some(idx) = old_idx {
                let left_ok = idx == 0
                    || compare_tweet_desc(&self.all_posts[idx - 1].raw, &next_arc.raw)
                        != Ordering::Greater;
                let right_ok = idx + 1 >= self.all_posts.len()
                    || compare_tweet_desc(&next_arc.raw, &self.all_posts[idx + 1].raw)
                        != Ordering::Greater;
                if left_ok && right_ok {
                    self.all_posts[idx] = Arc::clone(&next_arc);
                } else {
                    self.all_posts.remove(idx);
                    let new_idx = self
                        .all_posts
                        .binary_search_by(|current| compare_tweet_desc(&current.raw, &next_arc.raw))
                        .unwrap_or_else(|pos| pos);
                    if new_idx >= self.all_posts.len() {
                        self.all_posts.push_back(Arc::clone(&next_arc));
                    } else {
                        self.all_posts.insert(new_idx, Arc::clone(&next_arc));
                    }
                }
            }

            let authors_changed = tweet_author_ids(&existing) != tweet_author_ids(&next_arc);
            if authors_changed {
                decrement_author_counts(&mut self.author_post_counts, &existing);
                increment_author_counts(&mut self.author_post_counts, &next_arc);
            }
            if prev_outer_post_id != next_outer_post_id {
                self.posts_by_id.remove(&prev_outer_post_id);
            }
            self.posts_by_id
                .insert(next_outer_post_id, Arc::clone(&next_arc));
            self.edit_root_to_post
                .insert(next_arc.edit_root_id, next_outer_post_id);
            if !self.pending_unread.is_empty() {
                self.pending_unread
                    .replace_id_if_present(prev_outer_post_id, next_outer_post_id);
            }

            let next_match = filter.evaluate_tweet(&next_arc, &self.profiles);
            let (visible_row_index, filter_membership_changed) = if update_visible {
                match (vis_idx, next_match) {
                    (Some(row_idx), Some(match_info)) => {
                        self.visible_rows[row_idx] = VisibleRow {
                            tweet_id: next_outer_post_id,
                            match_info,
                        };
                        (Some(row_idx), false)
                    }
                    (Some(row_idx), None) => {
                        self.visible_rows.remove(row_idx);
                        (None, true)
                    }
                    (None, Some(match_info)) => {
                        if !is_frozen {
                            self.insert_visible_sorted(&next_arc, match_info);
                            let idx = self
                                .visible_rows
                                .iter()
                                .position(|r| r.tweet_id == next_outer_post_id);
                            (idx, true)
                        } else {
                            self.deferred_backfill = true;
                            (None, false)
                        }
                    }
                    (None, None) => (None, false),
                }
            } else {
                (None, false)
            };

            return UpsertRingResult {
                outcome: PostIngestOutcome::UpdatedInPlace {
                    prev_outer_post_id,
                    next_outer_post_id,
                    prev_primary_post_id,
                    next_primary_post_id,
                    edit_root_id: next_arc.edit_root_id,
                    content_rev: next_rev,
                    visible_row_index,
                    filter_membership_changed,
                },
                evicted_from_visible: false,
                text_changed,
                match_info: next_match,
                indexed: Some(next_arc),
                authors_changed,
            };
        }

        if self.all_posts.len() == MAX_TWEETS
            && let Some(oldest) = self.all_posts.back()
            && oldest
                .raw
                .timestamp
                .cmp(&post.content.timestamp_ms.as_i64())
                .then_with(|| oldest.outer_post_id.cmp(&incoming_outer_id))
                != Ordering::Less
        {
            return UpsertRingResult {
                outcome: PostIngestOutcome::IgnoredDuplicateOrStale,
                evicted_from_visible: false,
                text_changed: false,
                match_info: None,
                indexed: None,
                authors_changed: false,
            };
        }

        let item = Arc::new(IndexedTweet::from_post(post));
        let insertion = self
            .all_posts
            .binary_search_by(|current| compare_tweet_desc(&current.raw, &item.raw))
            .unwrap_or_else(|idx| idx);
        if self.all_posts.len() == MAX_TWEETS && insertion >= MAX_TWEETS {
            return UpsertRingResult {
                outcome: PostIngestOutcome::IgnoredDuplicateOrStale,
                evicted_from_visible: false,
                text_changed: false,
                match_info: None,
                indexed: None,
                authors_changed: false,
            };
        }

        let mut evicted_from_visible = false;
        if self.all_posts.len() == MAX_TWEETS
            && let Some(evicted) = self.all_posts.pop_back()
        {
            self.edit_root_to_post.remove(&evicted.edit_root_id);
            self.posts_by_id.remove(&evicted.outer_post_id);
            decrement_author_counts(&mut self.author_post_counts, &evicted);
            if self
                .visible_rows
                .last()
                .is_some_and(|row| row.tweet_id == evicted.outer_post_id)
            {
                self.visible_rows.pop();
                evicted_from_visible = true;
            } else {
                let before_len = self.visible_rows.len();
                self.visible_rows
                    .retain(|row| row.tweet_id != evicted.outer_post_id);
                evicted_from_visible = self.visible_rows.len() != before_len;
            }
        }

        self.edit_root_to_post
            .insert(item.edit_root_id, item.outer_post_id);
        self.posts_by_id
            .insert(item.outer_post_id, Arc::clone(&item));
        increment_author_counts(&mut self.author_post_counts, &item);
        if insertion >= self.all_posts.len() {
            self.all_posts.push_back(Arc::clone(&item));
        } else {
            self.all_posts.insert(insertion, Arc::clone(&item));
        }

        let match_info = if update_visible {
            filter.evaluate_tweet(&item, &self.profiles)
        } else {
            None
        };
        UpsertRingResult {
            outcome: PostIngestOutcome::InsertedNew {
                outer_post_id: item.outer_post_id,
                edit_root_id: item.edit_root_id,
                is_backfill: item.is_backfill,
                matches_filter: match_info.is_some(),
            },
            evicted_from_visible,
            text_changed: false,
            match_info,
            indexed: Some(item),
            authors_changed: true,
        }
    }

    fn insert_visible_sorted(&mut self, tweet: &IndexedTweet, match_info: TweetMatchInfo) {
        let row = VisibleRow {
            tweet_id: tweet.outer_post_id,
            match_info,
        };
        if let Some(first) = self.visible_rows.first()
            && first.tweet_id != tweet.outer_post_id
            && self
                .posts_by_id
                .get(&first.tweet_id)
                .is_some_and(|other| compare_tweet_desc(&tweet.raw, &other.raw) == Ordering::Less)
        {
            self.visible_rows.insert(0, row);
            return;
        }
        if let Some(existing) = self
            .visible_rows
            .iter_mut()
            .find(|r| r.tweet_id == tweet.outer_post_id)
        {
            existing.match_info = match_info;
            return;
        }
        let pos = self.visible_rows.iter().position(|row| {
            self.posts_by_id
                .get(&row.tweet_id)
                .is_some_and(|other| compare_tweet_desc(&tweet.raw, &other.raw) == Ordering::Less)
        });
        match pos {
            Some(idx) => self.visible_rows.insert(idx, row),
            None => self.visible_rows.push(row),
        }
    }

    pub fn upsert_profile(&mut self, profile: XUserProfile) -> bool {
        let x_user_id = profile.x_user_id;
        let author = AuthorProfile::from(profile);
        let evicted = if self.author_post_counts.contains_key(&x_user_id) {
            if let Some(index) = self
                .pending_profiles
                .iter()
                .position(|&pending| pending == x_user_id)
            {
                self.pending_profiles.remove(index);
            }
            false
        } else {
            self.track_pending_profile(x_user_id)
        };
        if let Some(current) = self.profiles.get(&x_user_id)
            && (current.as_ref() == &author
                || author.revision < current.revision
                || (author.revision != 0 && author.revision == current.revision))
        {
            return evicted;
        }
        self.profiles.insert(x_user_id, Arc::new(author));
        true
    }

    fn track_pending_profile(&mut self, x_user_id: u64) -> bool {
        if let Some(index) = self
            .pending_profiles
            .iter()
            .position(|&pending| pending == x_user_id)
        {
            self.pending_profiles.remove(index);
        }
        self.pending_profiles.push_back(x_user_id);
        if self.pending_profiles.len() <= MAX_TWEET_AUTHORS {
            return false;
        }
        let Some(evicted) = self.pending_profiles.pop_front() else {
            return false;
        };
        self.profiles.remove(&evicted).is_some()
    }

    pub fn prune_profiles(&mut self) -> bool {
        let prev = self.profiles.len();
        self.profiles
            .retain(|x_user_id, _| self.author_post_counts.contains_key(x_user_id));
        self.pending_profiles.clear();
        self.profiles.len() != prev
    }

    pub fn for_each_visible_media_request(
        &self,
        visible_range: Range<usize>,
        overscan: usize,
        layout_mode: FeedLayoutMode,
        include_post_media: bool,
        mut f: impl FnMut(&str, MediaTier),
    ) {
        let start = visible_range.start.saturating_sub(overscan);
        let end = visible_range
            .end
            .saturating_add(overscan)
            .min(self.visible_rows.len());
        if start >= end {
            return;
        }
        for row in &self.visible_rows[start..end] {
            let Some(tweet) = self.posts_by_id.get(&row.tweet_id) else {
                continue;
            };
            if let Some(author) = self.profiles.get(&tweet.primary_user_id)
                && !author.avatar_url.is_empty()
            {
                f(author.avatar_url.as_str(), MediaTier::Avatar);
            }
            if layout_mode == FeedLayoutMode::Card {
                if let Some(qid) = tweet.quote_user_id
                    && let Some(q_author) = self.profiles.get(&qid)
                    && !q_author.avatar_url.is_empty()
                {
                    f(q_author.avatar_url.as_str(), MediaTier::Avatar);
                }
                if include_post_media {
                    let (displayed, _) = tweet.raw.displayed();
                    for media in displayed.media.iter().take(4) {
                        if !media.preview_url.is_empty() {
                            f(media.preview_url.as_str(), MediaTier::FeedTile);
                        }
                    }
                }
            }
        }
    }

    pub fn visible_media_requests(
        &self,
        visible_range: Range<usize>,
        overscan: usize,
        layout_mode: FeedLayoutMode,
        include_post_media: bool,
    ) -> Vec<(SmolStr, MediaTier)> {
        let start = visible_range.start.saturating_sub(overscan);
        let end = visible_range
            .end
            .saturating_add(overscan)
            .min(self.visible_rows.len());
        if start >= end {
            return Vec::new();
        }
        let mut out: Vec<(SmolStr, MediaTier)> = Vec::with_capacity((end - start) * 3);
        let mut index: AHashMap<SmolStr, usize> = AHashMap::with_capacity((end - start) * 3);
        let mut push_req = |url: &str, tier: MediaTier| {
            if !plausible_media_url(url) {
                return;
            }
            if let Some(&pos) = index.get(url) {
                if tier > out[pos].1 {
                    out[pos].1 = tier;
                }
                return;
            }
            let key = SmolStr::new(url);
            index.insert(key.clone(), out.len());
            out.push((key, tier));
        };

        for row in &self.visible_rows[start..end] {
            let Some(tweet) = self.posts_by_id.get(&row.tweet_id) else {
                continue;
            };
            if let Some(author) = self.profiles.get(&tweet.primary_user_id) {
                push_req(author.avatar_url.as_str(), MediaTier::Avatar);
            }
            if layout_mode == FeedLayoutMode::Card {
                if let Some(qid) = tweet.quote_user_id
                    && let Some(q_author) = self.profiles.get(&qid)
                {
                    push_req(q_author.avatar_url.as_str(), MediaTier::Avatar);
                }
                if include_post_media {
                    let (displayed, _) = tweet.raw.displayed();
                    for media in displayed.media.iter().take(4) {
                        push_req(media.preview_url.as_str(), MediaTier::FeedTile);
                    }
                }
            }
        }
        out
    }

    pub fn media_urls(&self) -> Vec<SmolStr> {
        let mut urls = Vec::with_capacity(self.all_posts.len() * 4);
        let mut seen = AHashSet::with_capacity(self.all_posts.len() * 4);
        for tweet in &self.all_posts {
            collect_media_urls(&tweet.raw, &self.profiles, &mut urls, &mut seen);
            if urls.len() >= MAX_MEDIA_URLS {
                break;
            }
        }
        urls
    }

    pub fn active_media_urls(
        &self,
        selections: Option<&SelectionData>,
        search_results: Option<&[XUserProfile]>,
    ) -> AHashSet<SmolStr> {
        let mut urls = self.media_urls();
        let mut seen: AHashSet<SmolStr> = urls.iter().cloned().collect();
        if let Some(sel) = selections {
            for item in sel.selections() {
                if let Some(profile) = item.profile.as_ref() {
                    push_plausible_url(profile.avatar_url.as_str(), &mut urls, &mut seen);
                }
            }
        }
        if let Some(results) = search_results {
            for profile in results {
                push_plausible_url(profile.avatar_url.as_str(), &mut urls, &mut seen);
            }
        }
        seen
    }
}

fn compare_tweet_desc(a: &TweetItem, b: &TweetItem) -> Ordering {
    b.timestamp
        .cmp(&a.timestamp)
        .then_with(|| b.tweet_id.cmp(&a.tweet_id))
}

fn tweet_author_ids(tweet: &IndexedTweet) -> ([u64; 3], usize) {
    let mut ids = [tweet.outer_user_id, 0, 0];
    let mut len = 1usize;
    if tweet.primary_user_id != tweet.outer_user_id {
        ids[len] = tweet.primary_user_id;
        len += 1;
    }
    if let Some(qid) = tweet.quote_user_id
        && !ids[..len].contains(&qid)
    {
        ids[len] = qid;
        len += 1;
    }
    (ids, len)
}

fn increment_author_counts(counts: &mut AHashMap<u64, u32>, tweet: &IndexedTweet) {
    let (ids, len) = tweet_author_ids(tweet);
    for &uid in &ids[..len] {
        *counts.entry(uid).or_insert(0) += 1;
    }
}

fn decrement_author_counts(counts: &mut AHashMap<u64, u32>, tweet: &IndexedTweet) {
    let (ids, len) = tweet_author_ids(tweet);
    for &uid in &ids[..len] {
        if let Some(c) = counts.get_mut(&uid) {
            if *c <= 1 {
                counts.remove(&uid);
            } else {
                *c -= 1;
            }
        }
    }
}

fn collect_media_urls(
    tweet: &TweetItem,
    profiles: &AHashMap<u64, Arc<AuthorProfile>>,
    urls: &mut Vec<SmolStr>,
    seen: &mut AHashSet<SmolStr>,
) {
    if let Some(author) = profiles.get(&tweet.x_user_id) {
        push_plausible_url(author.avatar_url.as_str(), urls, seen);
    }
    for media in tweet.media.iter() {
        if urls.len() >= MAX_MEDIA_URLS {
            return;
        }
        push_plausible_url(media.preview_url.as_str(), urls, seen);
    }
    if let Some(TweetReferenceItem::Repost(inner) | TweetReferenceItem::Quote(inner)) =
        tweet.reference.as_ref()
    {
        collect_media_urls(inner, profiles, urls, seen);
    }
}

pub const fn extract_entitlement_quota(entitlements: &SessionEntitlements) -> u32 {
    entitlements.features.x_feed
}

pub fn format_followers_following(profile: &XUserProfile, lang: &LanguageState) -> SmolStr {
    format_followers_following_counts(profile.followers_count, profile.following_count, lang)
}

pub fn format_followers_following_counts(
    followers_count: u64,
    following_count: u64,
    lang: &LanguageState,
) -> SmolStr {
    let followers = crate::clock::format_count(followers_count);
    let following = crate::clock::format_count(following_count);
    if followers_count == 1 {
        t!(
            lang.translate(),
            "widget.x_feed.followers_following_one_follower",
            followers = followers,
            following = following
        )
    } else {
        t!(
            lang.translate(),
            "widget.x_feed.followers_following",
            followers = followers,
            following = following
        )
    }
}

pub fn selection_status_label(status: XSelectionStatus, lang: &LanguageState) -> SmolStr {
    match status {
        XSelectionStatus::Active => lang.text("widget.x_feed.active"),
        XSelectionStatus::PausedByQuota => lang.text("widget.x_feed.paused_by_quota"),
    }
}

pub fn selection_username<'a>(
    selection: &'a XSelection,
    hints: &'a AHashMap<u64, SmolStr>,
) -> Option<&'a str> {
    match selection.profile.as_ref() {
        Some(profile) => Some(profile.username.as_str()),
        None => hints.get(&selection.x_user_id).map(SmolStr::as_str),
    }
}

pub fn selection_matches_filter(
    selection: &XSelection,
    hints: &AHashMap<u64, SmolStr>,
    filter: &str,
) -> bool {
    let query = filter.trim();
    if query.is_empty() {
        return true;
    }
    let needle = query.to_lowercase();
    selection_matches_lower_needle(selection, hints, needle.as_str())
}

pub fn selection_matches_lower_needle(
    selection: &XSelection,
    hints: &AHashMap<u64, SmolStr>,
    needle_lower: &str,
) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let mut id_buf = [0u8; 20];
    let id_str = format_u64_stack(selection.x_user_id, &mut id_buf);
    if id_str.contains(needle_lower) {
        return true;
    }
    if let Some(profile) = selection.profile.as_ref()
        && (contains_case_insensitive_lower_needle(profile.username.as_str(), needle_lower)
            || contains_case_insensitive_lower_needle(profile.display_name.as_str(), needle_lower))
    {
        return true;
    }
    if let Some(hint) = hints.get(&selection.x_user_id)
        && contains_case_insensitive_lower_needle(hint.as_str(), needle_lower)
    {
        return true;
    }
    false
}

fn format_u64_stack(mut value: u64, buf: &mut [u8; 20]) -> &str {
    if value == 0 {
        buf[19] = b'0';
        return std::str::from_utf8(&buf[19..]).unwrap_or("0");
    }
    let mut pos = buf.len();
    while value > 0 {
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    std::str::from_utf8(&buf[pos..]).unwrap_or("0")
}

fn contains_case_insensitive_lower_needle(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() && haystack.is_ascii() && needle_lower.is_ascii() {
        return false;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        let first = n[0];
        let limit = h.len() - n.len();
        for i in 0..=limit {
            if h[i].to_ascii_lowercase() == first && h[i..i + n.len()].eq_ignore_ascii_case(n) {
                return true;
            }
        }
        return false;
    }
    haystack.to_lowercase().contains(needle_lower)
}

pub fn retain_unnamed_hints(
    hints: &AHashMap<u64, SmolStr>,
    selections: &[XSelection],
) -> AHashMap<u64, SmolStr> {
    let mut retained = AHashMap::with_capacity(hints.len());
    for (&x_user_id, username) in hints {
        let unnamed = selections
            .iter()
            .any(|selection| selection.profile.is_none() && selection.x_user_id == x_user_id);
        if unnamed {
            retained.insert(x_user_id, username.clone());
        }
    }
    retained
}

#[derive(Clone, Debug)]
pub struct SelectionData {
    selections: Arc<[XSelection]>,
    by_user_id: Arc<AHashMap<u64, usize>>,
    active_count: usize,
    paused_count: usize,
    swaps_used_30d: u32,
    swaps_limit_30d: u32,
}

impl PartialEq for SelectionData {
    fn eq(&self, other: &Self) -> bool {
        self.selections == other.selections
    }
}

impl Eq for SelectionData {}

impl SelectionData {
    pub fn from_vec(selections: Vec<XSelection>) -> Self {
        let mut by_user_id = AHashMap::with_capacity(selections.len());
        let mut active_count = 0usize;
        let mut paused_count = 0usize;
        let mut swaps_used_30d = 0u32;
        let mut swaps_limit_30d = 0u32;
        for (idx, sel) in selections.iter().enumerate() {
            by_user_id.entry(sel.x_user_id).or_insert(idx);
            match sel.status {
                XSelectionStatus::Active => active_count += 1,
                XSelectionStatus::PausedByQuota => paused_count += 1,
            }
            swaps_used_30d = swaps_used_30d.max(sel.swaps_used_30d);
            swaps_limit_30d = swaps_limit_30d.max(sel.swaps_limit_30d);
        }
        Self {
            selections: selections.into(),
            by_user_id: Arc::new(by_user_id),
            active_count,
            paused_count,
            swaps_used_30d,
            swaps_limit_30d,
        }
    }

    pub fn selections(&self) -> &[XSelection] {
        &self.selections
    }

    pub fn len(&self) -> usize {
        self.selections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selections.is_empty()
    }

    pub const fn active_count(&self) -> usize {
        self.active_count
    }

    pub const fn paused_count(&self) -> usize {
        self.paused_count
    }

    pub const fn swaps_used_30d(&self) -> u32 {
        self.swaps_used_30d
    }

    pub const fn swaps_limit_30d(&self) -> u32 {
        self.swaps_limit_30d
    }

    pub const fn effective_swaps_limit(&self, session_quota: u32) -> u32 {
        if self.swaps_limit_30d > 0 {
            self.swaps_limit_30d
        } else {
            session_quota.saturating_mul(3)
        }
    }

    pub const fn swaps_exhausted(&self, session_quota: u32) -> bool {
        let limit = self.effective_swaps_limit(session_quota);
        limit > 0 && self.swaps_used_30d >= limit
    }

    pub fn get_by_user_id(&self, x_user_id: u64) -> Option<&XSelection> {
        let &idx = self.by_user_id.get(&x_user_id)?;
        self.selections.get(idx)
    }

    pub fn status_for_user(&self, x_user_id: u64) -> Option<XSelectionStatus> {
        self.get_by_user_id(x_user_id).map(|s| s.status)
    }

    pub fn contains_username(&self, username: &str, hints: &AHashMap<u64, SmolStr>) -> bool {
        self.selections.iter().any(|selection| {
            selection_username(selection, hints)
                .is_some_and(|name| name.eq_ignore_ascii_case(username))
        })
    }

    pub fn contains_user_id(&self, x_user_id: u64) -> bool {
        self.by_user_id.contains_key(&x_user_id)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DialogPage {
    #[default]
    Monitored,
    Add,
}

#[derive(Clone, Debug)]
pub struct XFeedWarm {
    pub account_id: SmolStr,
    pub selections: Option<SelectionData>,
    pub session_quota: Option<u32>,
    pub tweets: Vec<Arc<TweetItem>>,
    pub profiles: AHashMap<u64, Arc<AuthorProfile>>,
    pub scroll_y: f32,
    pub paused: bool,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum XFeedError {
    #[error("the X timeline stream is unavailable")]
    Unavailable,
    #[error("the X service failed: {0}")]
    Service(#[from] KytrixError),
    #[error("the X stream closed: {0:?}")]
    StreamClosed(data_core::stream::StreamCloseReason),
}

impl XFeedError {
    pub const fn is_entitlement_required(&self) -> bool {
        matches!(
            self,
            Self::Service(KytrixError::EntitlementRequired)
                | Self::StreamClosed(data_core::stream::StreamCloseReason::EntitlementRequired)
        )
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Service(error) => data_core::error::LocalizedError::i18n_key(error),
            Self::StreamClosed(reason) => data_core::error::LocalizedError::i18n_key(reason),
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Unavailable => lang.text("widget.x_feed.stream_unavailable"),
            Self::Service(error) => lang.text(data_core::error::LocalizedError::i18n_key(error)),
            Self::StreamClosed(reason) => {
                lang.text(data_core::error::LocalizedError::i18n_key(reason))
            }
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> widget::status::FailureSpec {
        widget::status::FailureSpec::new(
            SmolStr::new_static(self.code()),
            widget::status::LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialogError {
    InvalidHandleOrUrl,
    HandleNotFound,
    AlreadyMonitored,
    ProtectedAccount,
    QuotaFull { current: usize, limit: usize },
    SwapsExceeded { used: u32, limit: u32 },
    StreamUnavailable,
    Service(KytrixError),
    Unknown(MutationUnknown),
}

impl DialogError {
    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::InvalidHandleOrUrl => lang.text("widget.x_feed.invalid_handle_or_url"),
            Self::HandleNotFound => lang.text("widget.x_feed.handle_not_found"),
            Self::AlreadyMonitored => lang.text("widget.x_feed.already_monitored"),
            Self::ProtectedAccount => lang.text("widget.x_feed.protected_account"),
            Self::QuotaFull { .. } => lang.text("widget.x_feed.quota_exceeded"),
            Self::SwapsExceeded { used, limit } => t!(
                lang.translate(),
                "widget.x_feed.swaps_exceeded",
                used = *used,
                limit = *limit
            ),
            Self::StreamUnavailable => lang.text("widget.x_feed.stream_unavailable"),
            Self::Service(error) => lang.text(data_core::error::LocalizedError::i18n_key(error)),
            Self::Unknown(error) => lang.text(data_core::error::LocalizedError::i18n_key(error)),
        }
    }

    pub fn detail(&self) -> Option<SmolStr> {
        match self {
            Self::QuotaFull { current, limit } => Some(format_smolstr!("{current}/{limit}")),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DialogNotice {
    Added,
    Error(DialogError),
}
