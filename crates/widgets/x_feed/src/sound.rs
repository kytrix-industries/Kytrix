use std::time::{Duration, Instant};

use audio::{
    catalog::DEFAULT_PRESET,
    types::{AudioPriority, SoundCueId},
};
use widget::descriptor::SoundCueDescriptor;

pub const POST_SOUND_COOLDOWN: Duration = Duration::from_millis(2_500);
pub const POST_SOUND_COOLDOWN_MS: i64 = 2_500;
pub const PRIORITY_SOUND_COOLDOWN: Duration = Duration::from_millis(800);
pub const PRIORITY_SOUND_COOLDOWN_MS: i64 = 800;

pub const CUE_X_FEED_POST: SoundCueId = SoundCueId::new("x_feed.post");
pub const CUE_X_FEED_PRIORITY: SoundCueId = SoundCueId::new("x_feed.priority");

pub const X_FEED_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_X_FEED_POST,
        label_key: "audio.cue.x_feed_post",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_X_FEED_PRIORITY,
        label_key: "audio.cue.x_feed_priority",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::High,
    },
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum XFeedTone {
    Normal,
    Priority,
}

impl XFeedTone {
    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::Normal => CUE_X_FEED_POST,
            Self::Priority => CUE_X_FEED_PRIORITY,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct XFeedSoundThrottle {
    last_normal_instant: Option<Instant>,
    last_priority_instant: Option<Instant>,
    last_normal_ms: Option<i64>,
    last_priority_ms: Option<i64>,
}

impl XFeedSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_normal_instant: None,
            last_priority_instant: None,
            last_normal_ms: None,
            last_priority_ms: None,
        }
    }

    pub fn allows(&mut self, tone: XFeedTone, now: Instant) -> bool {
        match tone {
            XFeedTone::Normal => match self.last_normal_instant {
                Some(prev) if now.saturating_duration_since(prev) < POST_SOUND_COOLDOWN => false,
                _ => {
                    self.last_normal_instant = Some(now);
                    true
                }
            },
            XFeedTone::Priority => match self.last_priority_instant {
                Some(prev) if now.saturating_duration_since(prev) < PRIORITY_SOUND_COOLDOWN => {
                    false
                }
                _ => {
                    self.last_priority_instant = Some(now);
                    true
                }
            },
        }
    }

    pub fn allows_ms(&mut self, tone: XFeedTone, now_ms: i64) -> bool {
        match tone {
            XFeedTone::Normal => match self.last_normal_ms {
                Some(prev) if now_ms.saturating_sub(prev) < POST_SOUND_COOLDOWN_MS => false,
                _ => {
                    self.last_normal_ms = Some(now_ms);
                    true
                }
            },
            XFeedTone::Priority => match self.last_priority_ms {
                Some(prev) if now_ms.saturating_sub(prev) < PRIORITY_SOUND_COOLDOWN_MS => false,
                _ => {
                    self.last_priority_ms = Some(now_ms);
                    true
                }
            },
        }
    }

    pub fn reset(&mut self) {
        self.last_normal_instant = None;
        self.last_priority_instant = None;
        self.last_normal_ms = None;
        self.last_priority_ms = None;
    }
}
