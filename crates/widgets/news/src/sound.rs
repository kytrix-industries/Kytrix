use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use widget::descriptor::SoundCueDescriptor;

pub const CUE_NEWS_ALERT: SoundCueId = SoundCueId::new("news.alert");
pub const DEFAULT_PRESET: SoundPresetId = audio::catalog::DEFAULT_PRESET;

pub const NEWS_SOUND_CUES: &[SoundCueDescriptor] = &[SoundCueDescriptor {
    cue_id: CUE_NEWS_ALERT,
    label_key: "audio.cue.news_alert",
    default_preset: DEFAULT_PRESET,
    priority: AudioPriority::Normal,
}];

pub const STANDARD_COOLDOWN_MS: i64 = 3_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NewsSoundThrottle {
    last_alert_ms: Option<i64>,
}

impl NewsSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_alert_ms: None,
        }
    }

    pub fn allow(&self, now_ms: i64) -> bool {
        match self.last_alert_ms {
            Some(prev) => now_ms.saturating_sub(prev) >= STANDARD_COOLDOWN_MS,
            None => true,
        }
    }

    pub fn record(&mut self, now_ms: i64) {
        self.last_alert_ms = Some(now_ms);
    }

    pub fn allow_and_record(&mut self, now_ms: i64) -> bool {
        if self.allow(now_ms) {
            self.record(now_ms);
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        self.last_alert_ms = None;
    }
}
