use std::sync::Arc;

#[cfg(test)]
use crate::flac::decode_flac_bytes;
use crate::{
    dsp::{resample_stereo_interleaved, trim_leading_silence},
    error::AudioError,
    flac::decode_flac_static,
    types::SoundPresetId,
};

pub const PRESET_NEWS_CHIME: SoundPresetId = SoundPresetId::new("news_chime");
pub const PRESET_LIQ_SHORT: SoundPresetId = SoundPresetId::new("liq_short");
pub const PRESET_LIQ_LONG: SoundPresetId = SoundPresetId::new("liq_long");
pub const PRESET_LIQ_SHORT_WHALE: SoundPresetId = SoundPresetId::new("liq_short_whale");
pub const PRESET_LIQ_LONG_WHALE: SoundPresetId = SoundPresetId::new("liq_long_whale");
pub const PRESET_CRYSTAL_PING: SoundPresetId = SoundPresetId::new("crystal_ping");
pub const PRESET_SONAR_PULSE: SoundPresetId = SoundPresetId::new("sonar_pulse");
pub const PRESET_MARIMBA_DOUBLE: SoundPresetId = SoundPresetId::new("marimba_double");
pub const PRESET_GLASS_DROP: SoundPresetId = SoundPresetId::new("glass_drop");
pub const PRESET_DEEP_GONG: SoundPresetId = SoundPresetId::new("deep_gong");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetMeta {
    pub id: SoundPresetId,
    pub label_key: &'static str,
    pub flac_bytes: &'static [u8],
}

pub const BUILTIN_PRESETS: &[PresetMeta] = &[
    PresetMeta {
        id: PRESET_NEWS_CHIME,
        label_key: "audio.preset.news_chime",
        flac_bytes: include_bytes!("../assets/news_chime.flac"),
    },
    PresetMeta {
        id: PRESET_LIQ_SHORT,
        label_key: "audio.preset.liq_short",
        flac_bytes: include_bytes!("../assets/liq_short.flac"),
    },
    PresetMeta {
        id: PRESET_LIQ_LONG,
        label_key: "audio.preset.liq_long",
        flac_bytes: include_bytes!("../assets/liq_long.flac"),
    },
    PresetMeta {
        id: PRESET_LIQ_SHORT_WHALE,
        label_key: "audio.preset.liq_short_whale",
        flac_bytes: include_bytes!("../assets/liq_short_whale.flac"),
    },
    PresetMeta {
        id: PRESET_LIQ_LONG_WHALE,
        label_key: "audio.preset.liq_long_whale",
        flac_bytes: include_bytes!("../assets/liq_long_whale.flac"),
    },
    PresetMeta {
        id: PRESET_CRYSTAL_PING,
        label_key: "audio.preset.crystal_ping",
        flac_bytes: include_bytes!("../assets/crystal_ping.flac"),
    },
    PresetMeta {
        id: PRESET_SONAR_PULSE,
        label_key: "audio.preset.sonar_pulse",
        flac_bytes: include_bytes!("../assets/sonar_pulse.flac"),
    },
    PresetMeta {
        id: PRESET_MARIMBA_DOUBLE,
        label_key: "audio.preset.marimba_double",
        flac_bytes: include_bytes!("../assets/marimba_double.flac"),
    },
    PresetMeta {
        id: PRESET_GLASS_DROP,
        label_key: "audio.preset.glass_drop",
        flac_bytes: include_bytes!("../assets/glass_drop.flac"),
    },
    PresetMeta {
        id: PRESET_DEEP_GONG,
        label_key: "audio.preset.deep_gong",
        flac_bytes: include_bytes!("../assets/deep_gong.flac"),
    },
];

pub fn preset_index(id: SoundPresetId) -> Option<u16> {
    BUILTIN_PRESETS
        .iter()
        .position(|meta| meta.id == id)
        .map(|idx| idx as u16)
}

pub fn preset_index_by_str(id: &str) -> Option<u16> {
    BUILTIN_PRESETS
        .iter()
        .position(|meta| meta.id.as_str() == id)
        .map(|idx| idx as u16)
}

#[derive(Clone, Debug, PartialEq)]
pub struct MasterClip {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MasterSoundBank {
    clips: Vec<MasterClip>,
}

impl MasterSoundBank {
    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn clip(&self, index: usize) -> Option<&MasterClip> {
        self.clips.get(index)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundBankSnapshot {
    sample_rate: u32,
    clips: Vec<Vec<f32>>,
}

impl SoundBankSnapshot {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn clip(&self, preset_idx: u16) -> Option<&[f32]> {
        self.clips.get(usize::from(preset_idx)).map(Vec::as_slice)
    }
}

pub fn decode_master_bank() -> Result<MasterSoundBank, AudioError> {
    let mut clips = Vec::with_capacity(BUILTIN_PRESETS.len());
    for entry in BUILTIN_PRESETS {
        clips.push(decode_clip_trimmed(decode_flac_static(entry.flac_bytes)?)?);
    }
    Ok(MasterSoundBank { clips })
}

#[cfg(test)]
pub(crate) fn decode_bank_entries(entries: &[&[u8]]) -> Result<MasterSoundBank, AudioError> {
    let mut clips = Vec::with_capacity(entries.len());
    for bytes in entries {
        clips.push(decode_clip_trimmed(decode_flac_bytes(bytes)?)?);
    }
    Ok(MasterSoundBank { clips })
}

fn decode_clip_trimmed(pcm: crate::flac::DecodedPcm) -> Result<MasterClip, AudioError> {
    let samples =
        if pcm.samples.len() >= 2 && (pcm.samples[0].abs() > 1e-4 || pcm.samples[1].abs() > 1e-4) {
            pcm.samples
        } else {
            trim_leading_silence(&pcm.samples, pcm.sample_rate, 1e-4)
        };
    if samples.is_empty() {
        return Err(AudioError::EmptyAudio);
    }
    Ok(MasterClip {
        sample_rate: pcm.sample_rate,
        samples,
    })
}

pub fn prepare_bank_for_rate(master: &MasterSoundBank, target_rate: u32) -> Arc<SoundBankSnapshot> {
    let effective_rate = if target_rate == 0 {
        48_000
    } else {
        target_rate
    };
    let clips = master
        .clips
        .iter()
        .map(|clip| resample_stereo_interleaved(&clip.samples, clip.sample_rate, effective_rate))
        .collect();
    Arc::new(SoundBankSnapshot {
        sample_rate: effective_rate,
        clips,
    })
}
