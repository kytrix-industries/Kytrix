use std::collections::VecDeque;

use ahash::{AHashMap, AHashSet};
use i18n::{t, translate::Translate};
use kytrix_model::domains::XUserProfile;
use smol_str::{SmolStr, format_smolstr};
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{config::XFeedConfig, engine::IndexedPost};

pub const MAX_ALERT_SEEN_IDS: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct XFeedAlertBatch {
    pub play_normal_sound: bool,
    pub play_priority_sound: bool,
    pub toast: Option<ToastItem>,
    pub flash_post_ids: Vec<u64>,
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
        config: &XFeedConfig,
        tr: &Translate,
    ) -> XFeedAlertBatch {
        if posts.is_empty() {
            return XFeedAlertBatch::default();
        }

        let mut flash_post_ids = Vec::new();
        let mut normal_count = 0usize;
        let mut priority_count = 0usize;
        let mut lead_author: Option<SmolStr> = None;
        let mut lead_preview: Option<SmolStr> = None;
        let mut lead_is_priority = false;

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
            if is_muted(post, config) {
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

            let priority = is_priority(post, config);
            if config.filter.priority_only && !priority {
                continue;
            }

            if priority {
                priority_count += 1;
            } else {
                normal_count += 1;
            }
            flash_post_ids.push(post.canonical_id);

            if lead_author.is_none() || (priority && !lead_is_priority) {
                lead_author = Some(author_label(post.author_user_id, profiles));
                lead_preview = Some(body_preview(post));
                lead_is_priority = priority;
            }
        }

        let total_matched = normal_count + priority_count;
        if total_matched == 0 {
            return XFeedAlertBatch::default();
        }

        let play_priority_sound = config.alerts.sound_enabled && priority_count > 0;
        let play_normal_sound =
            config.alerts.sound_enabled && !config.alerts.priority_sound_only && normal_count > 0;

        let toast = if config.alerts.toast_enabled {
            Some(build_coalesced_toast(
                total_matched,
                priority_count > 0,
                lead_author.unwrap_or_else(|| SmolStr::new_static("X")),
                lead_preview,
                tr,
            ))
        } else {
            None
        };

        XFeedAlertBatch {
            play_normal_sound,
            play_priority_sound,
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

fn is_priority(post: &IndexedPost, config: &XFeedConfig) -> bool {
    config.is_priority_user(post.author_user_id)
        || post
            .reposter_user_id
            .is_some_and(|id| config.is_priority_user(id))
        || config
            .filter
            .highlight_keywords
            .iter()
            .any(|kw| !kw.is_empty() && post.search_haystack_lower.contains(kw.as_str()))
}

fn is_muted(post: &IndexedPost, config: &XFeedConfig) -> bool {
    config.is_muted_user(post.author_user_id)
        || post
            .reposter_user_id
            .is_some_and(|id| config.is_muted_user(id))
        || config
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
    has_priority: bool,
    lead_author: SmolStr,
    lead_preview: Option<SmolStr>,
    tr: &Translate,
) -> ToastItem {
    let tone = if has_priority {
        ToastTone::Warning
    } else {
        ToastTone::Info
    };
    let title = if total_matched == 1 {
        if has_priority {
            t!(
                tr,
                "widget.x_feed.toast_priority_post",
                author = lead_author
            )
        } else {
            t!(tr, "widget.x_feed.toast_new_post", author = lead_author)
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
