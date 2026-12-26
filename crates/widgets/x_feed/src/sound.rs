use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use widget::descriptor::SoundCueDescriptor;

pub const CUE_X_FEED_POST: SoundCueId = SoundCueId::new("x_feed.post");
pub const CUE_X_FEED_STARRED: SoundCueId = SoundCueId::new("x_feed.starred");
pub const CUE_X_FEED_KEYWORD: SoundCueId = SoundCueId::new("x_feed.keyword");
pub const DEFAULT_PRESET: SoundPresetId = audio::catalog::DEFAULT_PRESET;

pub const X_FEED_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_X_FEED_POST,
        label_key: "audio.cue.x_feed_post",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_X_FEED_STARRED,
        label_key: "audio.cue.x_feed_starred",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::High,
    },
    SoundCueDescriptor {
        cue_id: CUE_X_FEED_KEYWORD,
        label_key: "audio.cue.x_feed_keyword",
        default_preset: DEFAULT_PRESET,
        priority: AudioPriority::High,
    },
];

pub const SOUND_COOLDOWN_MS: i64 = 3_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct XFeedSoundThrottle {
    last_normal_ms: Option<i64>,
}

impl XFeedSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_normal_ms: None,
        }
    }

    pub fn allow_normal(&self, now_ms: i64) -> bool {
        match self.last_normal_ms {
            Some(prev) => now_ms.saturating_sub(prev) >= SOUND_COOLDOWN_MS,
            None => true,
        }
    }

    pub fn record_normal(&mut self, now_ms: i64) {
        self.last_normal_ms = Some(now_ms);
    }

    pub fn allow_and_record_normal(&mut self, now_ms: i64) -> bool {
        if self.allow_normal(now_ms) {
            self.record_normal(now_ms);
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        self.last_normal_ms = None;
    }
}
