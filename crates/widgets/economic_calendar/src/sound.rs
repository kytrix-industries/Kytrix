use std::time::{Duration, Instant};

use audio::{
    catalog::{PRESET_CRYSTAL_PING, PRESET_SONAR_PULSE},
    types::{AudioBus, AudioPriority, SoundCueId},
};
use widget::descriptor::SoundCueDescriptor;

pub const CALENDAR_SOUND_COOLDOWN: Duration = Duration::from_millis(800);
pub const CALENDAR_SOUND_COOLDOWN_MS: i64 = 800;

pub const CUE_CALENDAR_PRE_RELEASE: SoundCueId = SoundCueId::new("economic_calendar.pre_release");
pub const CUE_CALENDAR_LIVE_RELEASE: SoundCueId = SoundCueId::new("economic_calendar.live_release");

pub const ECONOMIC_CALENDAR_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_CALENDAR_PRE_RELEASE,
        label_key: "audio.cue.calendar_pre_release",
        default_preset: PRESET_SONAR_PULSE,
        bus: AudioBus::Alerts,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_CALENDAR_LIVE_RELEASE,
        label_key: "audio.cue.calendar_live_release",
        default_preset: PRESET_CRYSTAL_PING,
        bus: AudioBus::Alerts,
        priority: AudioPriority::High,
    },
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CalendarTone {
    PreRelease,
    LiveRelease,
}

impl CalendarTone {
    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::PreRelease => CUE_CALENDAR_PRE_RELEASE,
            Self::LiveRelease => CUE_CALENDAR_LIVE_RELEASE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CalendarSoundThrottle {
    last_instant: Option<Instant>,
    last_ms: Option<i64>,
}

impl CalendarSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_instant: None,
            last_ms: None,
        }
    }

    pub fn allows(&mut self, now: Instant) -> bool {
        match self.last_instant {
            Some(prev) if now.saturating_duration_since(prev) < CALENDAR_SOUND_COOLDOWN => false,
            _ => {
                self.last_instant = Some(now);
                true
            }
        }
    }

    pub fn allows_ms(&mut self, now_ms: i64) -> bool {
        match self.last_ms {
            Some(prev) if now_ms.saturating_sub(prev) < CALENDAR_SOUND_COOLDOWN_MS => false,
            _ => {
                self.last_ms = Some(now_ms);
                true
            }
        }
    }

    pub fn reset(&mut self) {
        self.last_instant = None;
        self.last_ms = None;
    }
}
