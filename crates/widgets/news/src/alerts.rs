use std::collections::VecDeque;

use ahash::AHashSet;
use i18n::{t, translate::Translate};
use smol_str::SmolStr;
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{config::NewsConfig, engine::IndexedNewsItem};

pub const MAX_ALERT_SEEN_IDS: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewsAlertBatch {
    pub should_play_sound: bool,
    pub toast: Option<ToastItem>,
    pub flash_ids: Vec<SmolStr>,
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
        tr: &Translate,
    ) -> NewsAlertBatch {
        if new_items.is_empty() {
            return NewsAlertBatch::default();
        }

        let mut flash_ids = Vec::new();
        let mut total_matched = 0usize;
        let mut lead_title: Option<SmolStr> = None;

        for &item in new_items {
            if item.wire_id.is_empty() || !self.record_seen(item.wire_id.as_str()) {
                continue;
            }
            if !config.categories.contains(item.raw.kind) {
                continue;
            }

            total_matched += 1;
            if lead_title.is_none() {
                lead_title = Some(headline_preview(item));
            }
            flash_ids.push(item.wire_id.clone());
        }

        if total_matched == 0 {
            return NewsAlertBatch::default();
        }

        let should_play_sound = config.alerts.sound_enabled;
        let toast = if config.alerts.toast_enabled {
            Some(build_coalesced_toast(total_matched, lead_title, tr))
        } else {
            None
        };

        NewsAlertBatch {
            should_play_sound,
            toast,
            flash_ids,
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
    lead_preview: Option<SmolStr>,
    tr: &Translate,
) -> ToastItem {
    if total_matched == 1 {
        let headline = lead_preview.unwrap_or_default();
        let title = t!(tr, "widget.news.toast_standard_single", title = headline);
        ToastItem::new(ToastTone::Info, title)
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
