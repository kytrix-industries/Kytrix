use std::time::{Duration, Instant};

use audio::{
    catalog::PRESET_NEWS_CHIME,
    types::{AudioBus, AudioPriority, SoundCueId},
};
use widget::descriptor::SoundCueDescriptor;

pub const SOUND_THROTTLE_INTERVAL: Duration = Duration::from_secs(10);

pub const CUE_NEWS_ALERT: SoundCueId = SoundCueId::new("news.alert");

pub const NEWS_SOUND_CUES: &[SoundCueDescriptor] = &[SoundCueDescriptor {
    cue_id: CUE_NEWS_ALERT,
    label_key: "audio.cue.news_alert",
    default_preset: PRESET_NEWS_CHIME,
    bus: AudioBus::Alerts,
    priority: AudioPriority::High,
}];

#[derive(Clone, Copy, Debug, Default)]
pub struct SoundThrottle {
    last: Option<Instant>,
}

impl SoundThrottle {
    pub const fn new() -> Self {
        Self { last: None }
    }

    pub fn allows(&mut self, now: Instant) -> bool {
        match self.last {
            Some(last) if now.saturating_duration_since(last) < SOUND_THROTTLE_INTERVAL => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}
