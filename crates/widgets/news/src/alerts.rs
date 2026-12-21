use std::collections::VecDeque;

use ahash::AHashSet;
use i18n::{t, translate::Translate};
use smol_str::SmolStr;
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{
    config::{NewsAlertScope, NewsConfig},
    engine::IndexedNewsItem,
    flash::NewsFlashKind,
    sound::NewsTone,
    text::CompiledKeywordRules,
};

pub const MAX_ALERT_SEEN_IDS: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewsAlertBatch {
    pub highest_tone: Option<NewsTone>,
    pub toast: Option<ToastItem>,
    pub flash_items: Vec<(SmolStr, NewsFlashKind)>,
}

#[derive(Default)]
pub struct NewsAlertEngine {
    seen_ids: AHashSet<SmolStr>,
    seen_order: VecDeque<SmolStr>,
}

impl NewsAlertEngine {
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

    pub fn is_seen(&self, wire_id: &str) -> bool {
        self.seen_ids.contains(wire_id)
    }

    pub fn seed_baseline<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        for id in ids {
            self.record_seen(id);
        }
    }

    pub fn evaluate_live_batch(
        &mut self,
        new_items: &[&IndexedNewsItem],
        config: &NewsConfig,
        rules: &CompiledKeywordRules,
        tr: &Translate,
    ) -> NewsAlertBatch {
        if new_items.is_empty() {
            return NewsAlertBatch::default();
        }

        let blocked_set: AHashSet<&str> =
            config.blocked_channels.iter().map(|c| c.as_str()).collect();
        let selected_set: AHashSet<&str> = config
            .selected_channels
            .iter()
            .map(|c| c.as_str())
            .collect();

        let mut flash_items = Vec::new();
        let mut total_matched = 0usize;
        let mut priority_count = 0usize;
        let mut lead_priority_title: Option<SmolStr> = None;
        let mut lead_standard_title: Option<SmolStr> = None;

        for &item in new_items {
            if item.wire_id.is_empty() || !self.record_seen(item.wire_id.as_str()) {
                continue;
            }
            if !config.categories.contains(item.raw.kind)
                || !config.sources.contains(item.raw.source)
            {
                continue;
            }
            if !selected_set.is_empty()
                && !item
                    .channel_lower
                    .as_deref()
                    .is_some_and(|ch| selected_set.contains(ch))
            {
                continue;
            }
            if !blocked_set.is_empty()
                && item
                    .channel_lower
                    .as_deref()
                    .is_some_and(|ch| blocked_set.contains(ch))
            {
                continue;
            }
            if rules.is_excluded(item.search_haystack_lower.as_str()) {
                continue;
            }

            let watch_matched = !rules
                .matched_watch_keywords(item.search_haystack_lower.as_str())
                .is_empty();
            let is_priority = (config.alerts.breaking_enabled && item.is_breaking) || watch_matched;

            if config.alerts.scope == NewsAlertScope::PriorityOnly && !is_priority {
                continue;
            }

            total_matched += 1;
            let flash_kind = if is_priority {
                priority_count += 1;
                if lead_priority_title.is_none() {
                    lead_priority_title = Some(headline_preview(item));
                }
                NewsFlashKind::Priority
            } else {
                if lead_standard_title.is_none() {
                    lead_standard_title = Some(headline_preview(item));
                }
                NewsFlashKind::Standard
            };
            flash_items.push((item.wire_id.clone(), flash_kind));
        }

        if total_matched == 0 {
            return NewsAlertBatch::default();
        }

        let highest_tone = if config.alerts.sound_enabled {
            Some(if priority_count > 0 {
                NewsTone::Priority
            } else {
                NewsTone::Standard
            })
        } else {
            None
        };

        let toast = if config.alerts.toast_enabled {
            Some(build_coalesced_toast(
                total_matched,
                priority_count,
                lead_priority_title.or(lead_standard_title),
                tr,
            ))
        } else {
            None
        };

        NewsAlertBatch {
            highest_tone,
            toast,
            flash_items,
        }
    }

    fn record_seen(&mut self, wire_id: &str) -> bool {
        if wire_id.is_empty() || self.seen_ids.contains(wire_id) {
            return false;
        }
        while self.seen_ids.len() >= MAX_ALERT_SEEN_IDS {
            if let Some(evicted) = self.seen_order.pop_front() {
                self.seen_ids.remove(evicted.as_str());
            } else {
                break;
            }
        }
        let owned = SmolStr::new(wire_id);
        self.seen_ids.insert(owned.clone());
        self.seen_order.push_back(owned);
        true
    }
}

fn headline_preview(item: &IndexedNewsItem) -> SmolStr {
    let raw = item
        .raw
        .title
        .as_deref()
        .filter(|t| !t.is_empty())
        .unwrap_or(item.raw.content.as_str())
        .trim();
    let end = raw.char_indices().nth(96).map_or(raw.len(), |(idx, _)| idx);
    if end < raw.len() {
        SmolStr::new(format!("{}...", raw[..end].trim_end()))
    } else {
        SmolStr::new(raw)
    }
}

fn build_coalesced_toast(
    total_matched: usize,
    priority_count: usize,
    lead_preview: Option<SmolStr>,
    tr: &Translate,
) -> ToastItem {
    if priority_count == 1 && total_matched == 1 {
        let headline = lead_preview.unwrap_or_default();
        let title = t!(tr, "widget.news.toast_priority_single", title = headline);
        ToastItem::new(ToastTone::Warning, title)
    } else if priority_count >= 1 {
        let title = t!(
            tr,
            "widget.news.toast_priority_batch",
            count = priority_count
        );
        let mut toast = ToastItem::new(ToastTone::Warning, title);
        if let Some(detail) = lead_preview
            && !detail.is_empty()
        {
            toast = toast.detail(detail);
        }
        toast
    } else {
        let title = t!(
            tr,
            "widget.news.toast_standard_batch",
            count = total_matched
        );
        let mut toast = ToastItem::new(ToastTone::Info, title);
        if let Some(detail) = lead_preview
            && !detail.is_empty()
        {
            toast = toast.detail(detail);
        }
        toast
    }
}
