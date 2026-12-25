use std::collections::VecDeque;

use ahash::AHashSet;
use i18n::{t, translate::Translate};
use smol_str::SmolStr;
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{
    config::{AlertConfig, AlertScope},
    sound::{XFeedSoundThrottle, XFeedTone},
};

pub const MAX_DEDUP: usize = 2_048;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AlertCandidate {
    pub post_id: u64,
    pub edit_root_id: u64,
    pub author_handle: SmolStr,
    pub is_vip: bool,
    pub has_keyword_hit: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlertEvaluationOutput {
    pub toast: Option<ToastItem>,
    pub chime: Option<XFeedTone>,
    pub triggered_count: usize,
    pub priority_count: usize,
}

#[derive(Clone, Debug)]
struct TriggeredPost {
    author_handle: SmolStr,
    is_priority: bool,
}

pub struct AlertEngine {
    initialized: bool,
    seen_ids: AHashSet<u64>,
    seen_order: VecDeque<u64>,
    sound_throttle: XFeedSoundThrottle,
}

impl Default for AlertEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AlertEngine {
    pub fn new() -> Self {
        Self {
            initialized: false,
            seen_ids: AHashSet::with_capacity(MAX_DEDUP),
            seen_order: VecDeque::with_capacity(MAX_DEDUP),
            sound_throttle: XFeedSoundThrottle::new(),
        }
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn dedup_len(&self) -> usize {
        self.seen_ids.len()
    }

    pub fn mark_reconnecting(&mut self) {
        self.initialized = false;
    }

    pub fn reset_all(&mut self) {
        self.initialized = false;
        self.seen_ids.clear();
        self.seen_order.clear();
        self.sound_throttle.reset();
    }

    pub fn seed_baseline<I: IntoIterator<Item = u64>>(&mut self, edit_root_ids: I) {
        for edit_root_id in edit_root_ids {
            self.insert_dedup(edit_root_id);
        }
        self.initialized = true;
    }

    pub fn record_silent(&mut self, edit_root_id: u64) {
        self.insert_dedup(edit_root_id);
    }

    pub fn evaluate_live(
        &mut self,
        candidates: &[AlertCandidate],
        config: &AlertConfig,
        now_ms: i64,
        translate: &Translate,
    ) -> AlertEvaluationOutput {
        if !self.initialized {
            for candidate in candidates {
                let key = if candidate.edit_root_id != 0 {
                    candidate.edit_root_id
                } else {
                    candidate.post_id
                };
                self.insert_dedup(key);
            }
            self.initialized = true;
            return AlertEvaluationOutput::default();
        }

        if candidates.is_empty() {
            return AlertEvaluationOutput::default();
        }

        let mut triggered: Vec<TriggeredPost> = Vec::new();
        for candidate in candidates {
            let key = if candidate.edit_root_id != 0 {
                candidate.edit_root_id
            } else {
                candidate.post_id
            };
            if !self.insert_dedup(key) {
                continue;
            }
            let is_priority = candidate.is_vip || candidate.has_keyword_hit;
            let in_scope = match config.scope {
                AlertScope::Off => false,
                AlertScope::VipAndKeywordOnly => is_priority,
                AlertScope::AllMatched => true,
            };
            if in_scope {
                triggered.push(TriggeredPost {
                    author_handle: candidate.author_handle.clone(),
                    is_priority,
                });
            }
        }

        if triggered.is_empty() {
            return AlertEvaluationOutput::default();
        }

        let priority_count = triggered.iter().filter(|item| item.is_priority).count();
        let top_idx = triggered
            .iter()
            .position(|item| item.is_priority)
            .unwrap_or(0);
        if top_idx > 0 {
            triggered.swap(0, top_idx);
        }

        let desired_tone = if priority_count > 0 {
            XFeedTone::Priority
        } else {
            XFeedTone::Normal
        };
        let chime = (config.sound_enabled && self.sound_throttle.allows_ms(desired_tone, now_ms))
            .then_some(desired_tone);

        let toast = config
            .toast_enabled
            .then(|| build_toast(&triggered, translate));

        AlertEvaluationOutput {
            toast,
            chime,
            triggered_count: triggered.len(),
            priority_count,
        }
    }

    fn insert_dedup(&mut self, edit_root_id: u64) -> bool {
        if !self.seen_ids.insert(edit_root_id) {
            return false;
        }
        self.seen_order.push_back(edit_root_id);
        while self.seen_ids.len() > MAX_DEDUP {
            if let Some(evicted) = self.seen_order.pop_front() {
                self.seen_ids.remove(&evicted);
            } else {
                break;
            }
        }
        true
    }
}

fn build_toast(triggered: &[TriggeredPost], translate: &Translate) -> ToastItem {
    let top = &triggered[0];
    let tone = if top.is_priority {
        ToastTone::Warning
    } else {
        ToastTone::Info
    };
    if triggered.len() == 1 {
        let title = t!(
            translate,
            "widget.x_feed.toast_new_post",
            author = top.author_handle
        );
        return ToastItem::new(tone, title);
    }
    let extra = triggered.len() - 1;
    let title = t!(
        translate,
        "widget.x_feed.toast_batch_posts",
        author = top.author_handle,
        count = extra
    );
    ToastItem::new(tone, title)
}
