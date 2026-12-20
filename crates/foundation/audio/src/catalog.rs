use std::sync::Arc;

#[cfg(test)]
use crate::flac::decode_flac_bytes;
use crate::{
    dsp::{resample_stereo_interleaved, trim_leading_silence_in_place},
    error::AudioError,
    flac::decode_flac_static,
    types::SoundPresetId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetMeta {
    pub id: SoundPresetId,
    pub display_name: &'static str,
    pub flac_bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/generated_presets.rs"));

pub fn preset_index(id: SoundPresetId) -> Option<u16> {
    preset_index_by_str(id.as_str())
}

pub fn preset_index_by_str(id: &str) -> Option<u16> {
    BUILTIN_PRESETS
        .binary_search_by(|meta| meta.id.as_str().cmp(id))
        .ok()
        .map(|idx| idx as u16)
}

#[derive(Clone, Debug, PartialEq)]
pub struct MasterClip {
    pub sample_rate: u32,
    pub samples: Arc<[f32]>,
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
    clips: Box<[Arc<[f32]>]>,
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
        self.clips.get(usize::from(preset_idx)).map(Arc::as_ref)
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

fn decode_clip_trimmed(mut pcm: crate::flac::DecodedPcm) -> Result<MasterClip, AudioError> {
    trim_leading_silence_in_place(&mut pcm.samples, 1e-4);
    if pcm.samples.is_empty() {
        return Err(AudioError::EmptyAudio);
    }
    Ok(MasterClip {
        sample_rate: pcm.sample_rate,
        samples: Arc::from(pcm.samples),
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
        .map(|clip| {
            if clip.sample_rate == effective_rate {
                Arc::clone(&clip.samples)
            } else {
                Arc::from(resample_stereo_interleaved(
                    &clip.samples,
                    clip.sample_rate,
                    effective_rate,
                ))
            }
        })
        .collect();
    Arc::new(SoundBankSnapshot {
        sample_rate: effective_rate,
        clips,
    })
}
