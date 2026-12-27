use std::sync::Arc;

#[cfg(test)]
use crate::flac::decode_flac_bytes_into;
use crate::{
    dsp::{SincResamplerLut, trim_leading_silence_tail},
    error::AudioError,
    flac::{decode_flac_static_into, parse_flac_stream_info},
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterClipRef<'a> {
    pub sample_rate: u32,
    pub samples: &'a [f32],
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundBankSnapshot {
    sample_rate: u32,
    samples: Arc<Vec<f32>>,
    ranges: Box<[(u32, u32)]>,
}

impl SoundBankSnapshot {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    #[inline]
    pub fn clip(&self, preset_idx: u16) -> Option<&[f32]> {
        let &(start, len) = self.ranges.get(usize::from(preset_idx))?;
        let start = start as usize;
        self.samples.get(start..start + (len as usize))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MasterSoundBank {
    samples: Arc<Vec<f32>>,
    clip_rates: Box<[u32]>,
    ranges: Box<[(u32, u32)]>,
    uniform_snapshot: Option<Arc<SoundBankSnapshot>>,
}

impl MasterSoundBank {
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn clip(&self, index: usize) -> Option<MasterClipRef<'_>> {
        let &(start, len) = self.ranges.get(index)?;
        let start = start as usize;
        let samples = self.samples.get(start..start + (len as usize))?;
        Some(MasterClipRef {
            sample_rate: self.clip_rates[index],
            samples,
        })
    }
}

pub fn decode_master_bank() -> Result<MasterSoundBank, AudioError> {
    let capacity: usize = BUILTIN_PRESETS
        .iter()
        .filter_map(|entry| parse_flac_stream_info(entry.flac_bytes).ok())
        .map(|info| (info.total_frames as usize).saturating_mul(2))
        .sum();
    let mut slab = Vec::with_capacity(capacity);
    let mut clip_rates = Vec::with_capacity(BUILTIN_PRESETS.len());
    let mut ranges = Vec::with_capacity(BUILTIN_PRESETS.len());
    for entry in BUILTIN_PRESETS {
        let clip_start = slab.len();
        let (sample_rate, _) = decode_flac_static_into(entry.flac_bytes, &mut slab)?;
        finalize_appended_clip(
            &mut slab,
            clip_start,
            sample_rate,
            &mut clip_rates,
            &mut ranges,
        )?;
    }
    Ok(finalize_master_bank(slab, clip_rates, ranges))
}

#[cfg(test)]
pub(crate) fn decode_bank_entries(entries: &[&[u8]]) -> Result<MasterSoundBank, AudioError> {
    let mut slab = Vec::new();
    let mut clip_rates = Vec::with_capacity(entries.len());
    let mut ranges = Vec::with_capacity(entries.len());
    for bytes in entries {
        let clip_start = slab.len();
        let (sample_rate, _) = decode_flac_bytes_into(bytes, &mut slab)?;
        finalize_appended_clip(
            &mut slab,
            clip_start,
            sample_rate,
            &mut clip_rates,
            &mut ranges,
        )?;
    }
    Ok(finalize_master_bank(slab, clip_rates, ranges))
}

fn finalize_appended_clip(
    slab: &mut Vec<f32>,
    clip_start: usize,
    sample_rate: u32,
    clip_rates: &mut Vec<u32>,
    ranges: &mut Vec<(u32, u32)>,
) -> Result<(), AudioError> {
    trim_leading_silence_tail(slab, clip_start, 1e-4);
    let len = slab.len() - clip_start;
    if len == 0 {
        return Err(AudioError::EmptyAudio);
    }
    clip_rates.push(sample_rate);
    ranges.push((clip_start as u32, len as u32));
    Ok(())
}

fn finalize_master_bank(
    slab: Vec<f32>,
    clip_rates: Vec<u32>,
    ranges: Vec<(u32, u32)>,
) -> MasterSoundBank {
    let samples = Arc::new(slab);
    let clip_rates = clip_rates.into_boxed_slice();
    let ranges = ranges.into_boxed_slice();
    let uniform_rate = clip_rates
        .first()
        .copied()
        .filter(|&first| clip_rates.iter().all(|&r| r == first));
    let uniform_snapshot = uniform_rate.map(|sample_rate| {
        Arc::new(SoundBankSnapshot {
            sample_rate,
            samples: Arc::clone(&samples),
            ranges: ranges.clone(),
        })
    });
    MasterSoundBank {
        samples,
        clip_rates,
        ranges,
        uniform_snapshot,
    }
}

pub fn prepare_bank_for_rate(master: &MasterSoundBank, target_rate: u32) -> Arc<SoundBankSnapshot> {
    let effective_rate = if target_rate == 0 {
        48_000
    } else {
        target_rate
    };
    if let Some(snap) = &master.uniform_snapshot
        && snap.sample_rate == effective_rate
    {
        return Arc::clone(snap);
    }

    let mut luts: Vec<(u32, SincResamplerLut)> = Vec::new();
    let mut total_out_samples = 0usize;
    for (idx, &src_rate) in master.clip_rates.iter().enumerate() {
        let len = master.ranges[idx].1 as usize;
        if src_rate == effective_rate {
            total_out_samples += len;
        } else {
            let lut = if let Some((_, existing)) = luts.iter().find(|(r, _)| *r == src_rate) {
                existing
            } else {
                luts.push((src_rate, SincResamplerLut::new(src_rate, effective_rate)));
                &luts.last().expect("pushed lut").1
            };
            total_out_samples += lut.estimated_output_frames(len / 2) * 2;
        }
    }

    let mut slab = Vec::with_capacity(total_out_samples);
    let mut ranges = Vec::with_capacity(master.ranges.len());
    for (idx, &src_rate) in master.clip_rates.iter().enumerate() {
        let (src_start, src_len) = master.ranges[idx];
        let src_slice = &master.samples[src_start as usize..(src_start + src_len) as usize];
        let out_start = slab.len() as u32;
        if src_rate == effective_rate {
            slab.extend_from_slice(src_slice);
        } else {
            let (_, lut) = luts
                .iter()
                .find(|(r, _)| *r == src_rate)
                .expect("precomputed lut");
            lut.resample_stereo_into(src_slice, &mut slab);
        }
        let out_len = (slab.len() as u32) - out_start;
        ranges.push((out_start, out_len));
    }

    Arc::new(SoundBankSnapshot {
        sample_rate: effective_rate,
        samples: Arc::new(slab),
        ranges: ranges.into_boxed_slice(),
    })
}
