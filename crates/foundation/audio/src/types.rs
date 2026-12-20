use std::{collections::BTreeMap, str::FromStr};

use platform_audio::api::StreamSpec;
use smol_str::SmolStr;

use crate::error::AudioError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioBus {
    Alerts,
    Ui,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioPriority {
    Low = 0,
    Normal = 1,
    High = 2,
    Critical = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SoundPresetId(&'static str);

impl SoundPresetId {
    pub const ALL: &'static [Self] = &[
        crate::catalog::PRESET_NEWS_CHIME,
        crate::catalog::PRESET_LIQ_SHORT,
        crate::catalog::PRESET_LIQ_LONG,
        crate::catalog::PRESET_LIQ_SHORT_WHALE,
        crate::catalog::PRESET_LIQ_LONG_WHALE,
        crate::catalog::PRESET_CRYSTAL_PING,
        crate::catalog::PRESET_SONAR_PULSE,
        crate::catalog::PRESET_MARIMBA_DOUBLE,
        crate::catalog::PRESET_GLASS_DROP,
        crate::catalog::PRESET_DEEP_GONG,
    ];

    pub const fn new(id: &'static str) -> Self {
        Self(id)
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl FromStr for SoundPresetId {
    type Err = AudioError;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|preset| preset.0 == id)
            .ok_or_else(|| AudioError::UnknownPreset(SmolStr::new(id)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SoundCueId(&'static str);

impl SoundCueId {
    pub const fn new(id: &'static str) -> Self {
        Self(id)
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CueRoute {
    pub preset_idx: u16,
    pub bus: AudioBus,
    pub priority: AudioPriority,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioPolicyConfig {
    pub muted: bool,
    pub master_volume: u8,
    pub alerts_volume: u8,
    pub ui_volume: u8,
    pub cue_overrides: BTreeMap<SmolStr, SmolStr>,
}

impl Default for AudioPolicyConfig {
    fn default() -> Self {
        Self {
            muted: false,
            master_volume: 100,
            alerts_volume: 100,
            ui_volume: 100,
            cue_overrides: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayRequest {
    pub preset_idx: u16,
    pub bus: AudioBus,
    pub priority: AudioPriority,
    pub gain: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioTelemetry {
    pub backend_name: &'static str,
    pub stream_spec: Option<StreamSpec>,
    pub running: bool,
    pub suspended_muted: bool,
    pub dropped_commands: u64,
    pub hot_swap_count: u64,
    pub active_voices: usize,
}
