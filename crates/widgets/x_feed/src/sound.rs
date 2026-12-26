use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use widget::descriptor::SoundCueDescriptor;

pub const CUE_X_FEED_POST: SoundCueId = SoundCueId::new("x_feed.post");
pub const CUE_X_FEED_PRIORITY: SoundCueId = SoundCueId::new("x_feed.priority");
pub const DEFAULT_PRESET: SoundPresetId = audio::catalog::DEFAULT_PRESET;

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

pub const SOUND_COOLDOWN_MS: i64 = 3_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct XFeedSoundThrottle {
    last_normal_ms: Option<i64>,
    last_priority_ms: Option<i64>,
}

impl XFeedSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_normal_ms: None,
            last_priority_ms: None,
        }
    }

    pub fn allow(&self, priority: bool, now_ms: i64) -> bool {
        let last = if priority {
            self.last_priority_ms
        } else {
            self.last_normal_ms
        };
        match last {
            Some(prev) => now_ms.saturating_sub(prev) >= SOUND_COOLDOWN_MS,
            None => true,
        }
    }

    pub fn record(&mut self, priority: bool, now_ms: i64) {
        if priority {
            self.last_priority_ms = Some(now_ms);
        } else {
            self.last_normal_ms = Some(now_ms);
        }
    }

    pub fn allow_and_record(&mut self, priority: bool, now_ms: i64) -> bool {
        if self.allow(priority, now_ms) {
            self.record(priority, now_ms);
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        self.last_normal_ms = None;
        self.last_priority_ms = None;
    }
}
