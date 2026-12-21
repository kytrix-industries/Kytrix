use audio::{
    catalog::DEFAULT_PRESET,
    types::{AudioPriority, SoundCueId},
};
use widget::descriptor::SoundCueDescriptor;

pub const CUE_NEWS_ALERT: SoundCueId = SoundCueId::new("news.alert");
pub const CUE_NEWS_PRIORITY: SoundCueId = SoundCueId::new("news.priority");

pub const NEWS_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_NEWS_ALERT,
        label_key: "audio.cue.news_alert",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_NEWS_PRIORITY,
        label_key: "audio.cue.news_priority",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::High,
    },
];

pub const STANDARD_COOLDOWN_MS: i64 = 3_000;
pub const PRIORITY_COOLDOWN_MS: i64 = 1_200;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NewsTone {
    Standard,
    Priority,
}

impl NewsTone {
    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::Standard => CUE_NEWS_ALERT,
            Self::Priority => CUE_NEWS_PRIORITY,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NewsSoundThrottle {
    last_standard_ms: Option<i64>,
    last_priority_ms: Option<i64>,
}

impl NewsSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_standard_ms: None,
            last_priority_ms: None,
        }
    }

    pub fn allow(&self, tone: NewsTone, now_ms: i64) -> bool {
        let (last, cooldown) = match tone {
            NewsTone::Standard => (self.last_standard_ms, STANDARD_COOLDOWN_MS),
            NewsTone::Priority => (self.last_priority_ms, PRIORITY_COOLDOWN_MS),
        };
        match last {
            Some(prev) => now_ms.saturating_sub(prev) >= cooldown,
            None => true,
        }
    }

    pub fn record(&mut self, tone: NewsTone, now_ms: i64) {
        match tone {
            NewsTone::Standard => self.last_standard_ms = Some(now_ms),
            NewsTone::Priority => self.last_priority_ms = Some(now_ms),
        }
    }

    pub fn allow_and_record(&mut self, tone: NewsTone, now_ms: i64) -> bool {
        if self.allow(tone, now_ms) {
            self.record(tone, now_ms);
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        self.last_standard_ms = None;
        self.last_priority_ms = None;
    }
}
