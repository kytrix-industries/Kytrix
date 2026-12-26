use std::collections::VecDeque;

use ahash::{AHashMap, AHashSet};
use i18n::{t, translate::Translate};
use kytrix_model::domains::{XSelection, XUserProfile};
use smol_str::{SmolStr, format_smolstr};
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{config::XFeedConfig, engine::IndexedPost};

pub const MAX_ALERT_SEEN_IDS: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct XFeedAlertBatch {
    pub play_normal_sound: bool,
    pub play_starred_sound: bool,
    pub play_keyword_sound: bool,
    pub toast: Option<ToastItem>,
    pub flash_post_ids: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ToastTier {
    Normal,
    Keyword,
    Starred,
}

#[derive(Default)]
pub struct XFeedAlertEngine {
    seen_ids: AHashSet<u64>,
    seen_order: VecDeque<u64>,
}

impl XFeedAlertEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.seen_ids.clear();
        self.seen_order.clear();
    }

    pub fn seen_len(&self) -> usize {
        self.seen_ids.len()
    }

    pub fn is_seen(&self, post_id: u64) -> bool {
        self.seen_ids.contains(&post_id)
    }

    pub fn seed_baseline(&mut self, post_ids: impl IntoIterator<Item = u64>) {
        for id in post_ids {
            self.record_seen(id);
        }
    }

    pub fn evaluate_live_batch(
        &mut self,
        posts: &[&IndexedPost],
        profiles: &AHashMap<u64, XUserProfile>,
        selections: &[XSelection],
        config: &XFeedConfig,
        tr: &Translate,
    ) -> XFeedAlertBatch {
        if posts.is_empty() {
            return XFeedAlertBatch::default();
        }

        let mut flash_post_ids = Vec::new();
        let mut total_matched = 0usize;
        let mut play_starred_sound = false;
        let mut play_keyword_sound = false;
        let mut play_normal_sound = false;
        let mut lead_tier: Option<ToastTier> = None;
        let mut lead_author: Option<SmolStr> = None;
        let mut lead_preview: Option<SmolStr> = None;

        for &post in posts {
            if post.canonical_id == 0 {
                continue;
            }
            if post.raw.is_backfill {
                self.record_seen(post.canonical_id);
                continue;
            }
            if !self.record_seen(post.canonical_id) {
                continue;
            }
            if is_muted(post, selections, config) {
                continue;
            }
            if !config.filter.show_reposts && post.is_repost {
                continue;
            }
            if !config.filter.show_quotes && post.has_quote {
                continue;
            }
            if config.filter.media_only && !post.has_media {
                continue;
            }

            let is_starred = is_starred_account(post, selections, config);
            if config.filter.starred_only && !is_starred {
                continue;
            }
            let is_keyword = is_keyword_match(post, config);

            let starred_trig = is_starred && config.alerts.starred_sound;
            let keyword_trig = !starred_trig && is_keyword && config.alerts.keyword_sound;
            let normal_trig = !starred_trig && !keyword_trig && config.alerts.normal_sound;

            if config.alerts.sound_enabled {
                play_starred_sound |= starred_trig;
                play_keyword_sound |= keyword_trig;
                play_normal_sound |= normal_trig;
            }

            total_matched += 1;
            flash_post_ids.push(post.canonical_id);

            let tier = if is_starred {
                ToastTier::Starred
            } else if is_keyword {
                ToastTier::Keyword
            } else {
                ToastTier::Normal
            };
            if lead_tier.is_none_or(|prev| tier > prev) {
                lead_tier = Some(tier);
                let label_uid = if tier == ToastTier::Starred {
                    post.monitored_owner_id()
                } else {
                    post.author_user_id
                };
                lead_author = Some(author_label(label_uid, profiles));
                lead_preview = Some(body_preview(post));
            }
        }

        if total_matched == 0 {
            return XFeedAlertBatch::default();
        }

        let toast = if config.alerts.toast_enabled {
            Some(build_coalesced_toast(
                total_matched,
                lead_tier.unwrap_or(ToastTier::Normal),
                lead_author.unwrap_or_else(|| SmolStr::new_static("X")),
                lead_preview,
                tr,
            ))
        } else {
            None
        };

        XFeedAlertBatch {
            play_normal_sound,
            play_starred_sound,
            play_keyword_sound,
            toast,
            flash_post_ids,
        }
    }

    fn record_seen(&mut self, post_id: u64) -> bool {
        if post_id == 0 || self.seen_ids.contains(&post_id) {
            return false;
        }
        while self.seen_ids.len() >= MAX_ALERT_SEEN_IDS {
            if let Some(evicted) = self.seen_order.pop_front() {
                self.seen_ids.remove(&evicted);
            } else {
                break;
            }
        }
        self.seen_ids.insert(post_id);
        self.seen_order.push_back(post_id);
        true
    }
}

fn is_user_followed(selections: &[XSelection], x_user_id: u64) -> bool {
    selections.iter().any(|s| s.x_user_id == x_user_id)
}

fn is_starred_account(post: &IndexedPost, selections: &[XSelection], config: &XFeedConfig) -> bool {
    let owner = post.monitored_owner_id();
    config.is_starred_user(owner) && is_user_followed(selections, owner)
}

fn is_keyword_match(post: &IndexedPost, config: &XFeedConfig) -> bool {
    config
        .filter
        .highlight_keywords
        .iter()
        .any(|kw| !kw.is_empty() && post.search_haystack_lower.contains(kw.as_str()))
}

fn is_muted(post: &IndexedPost, selections: &[XSelection], config: &XFeedConfig) -> bool {
    let owner = post.monitored_owner_id();
    if config.is_muted_user(owner) && is_user_followed(selections, owner) {
        return true;
    }
    config
        .filter
        .mute_keywords
        .iter()
        .any(|kw| !kw.is_empty() && post.search_haystack_lower.contains(kw.as_str()))
}

fn author_label(x_user_id: u64, profiles: &AHashMap<u64, XUserProfile>) -> SmolStr {
    if let Some(prof) = profiles.get(&x_user_id) {
        if !prof.display_name.trim().is_empty() {
            return prof.display_name.clone();
        }
        if !prof.username.trim().is_empty() {
            return format_smolstr!("@{}", prof.username.trim_start_matches('@'));
        }
    }
    format_smolstr!("#{x_user_id}")
}

fn body_preview(post: &IndexedPost) -> SmolStr {
    let raw = if !post.body_text.trim().is_empty() {
        post.body_text.trim()
    } else {
        post.quote_text.as_deref().unwrap_or("").trim()
    };
    let end = raw.char_indices().nth(96).map_or(raw.len(), |(idx, _)| idx);
    if end < raw.len() {
        format_smolstr!("{}...", raw[..end].trim_end())
    } else {
        SmolStr::new(raw)
    }
}

fn build_coalesced_toast(
    total_matched: usize,
    lead_tier: ToastTier,
    lead_author: SmolStr,
    lead_preview: Option<SmolStr>,
    tr: &Translate,
) -> ToastItem {
    let tone = match lead_tier {
        ToastTier::Starred | ToastTier::Keyword => ToastTone::Warning,
        ToastTier::Normal => ToastTone::Info,
    };
    let title = if total_matched == 1 {
        match lead_tier {
            ToastTier::Starred => {
                t!(tr, "widget.x_feed.toast_starred_post", author = lead_author)
            }
            ToastTier::Keyword => {
                t!(tr, "widget.x_feed.toast_keyword_post", author = lead_author)
            }
            ToastTier::Normal => t!(tr, "widget.x_feed.toast_new_post", author = lead_author),
        }
    } else {
        t!(
            tr,
            "widget.x_feed.toast_new_posts_batch",
            author = lead_author,
            count = total_matched - 1
        )
    };
    let mut toast = ToastItem::new(tone, title);
    if let Some(detail) = lead_preview
        && !detail.is_empty()
    {
        toast = toast.detail(detail);
    }
    toast
}
