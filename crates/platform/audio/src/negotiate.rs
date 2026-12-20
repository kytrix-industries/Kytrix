pub fn clamp_wasapi_period(
    preferred: u32,
    min_period: u32,
    max_period: u32,
    fundamental_period: u32,
    default_period: u32,
) -> u32 {
    if min_period == 0 && max_period == 0 {
        return if default_period > 0 {
            default_period
        } else {
            preferred.max(1)
        };
    }
    let lo = min_period.max(1);
    let hi = max_period.max(lo);
    let target = if preferred == 0 {
        default_period.max(lo)
    } else {
        preferred
    };
    let clamped = target.clamp(lo, hi);
    if fundamental_period <= 1 {
        return clamped;
    }
    let floor_mult = (clamped / fundamental_period) * fundamental_period;
    let ceil_mult = clamped
        .saturating_add(fundamental_period - 1)
        .checked_div(fundamental_period)
        .map_or(hi, |k| k.saturating_mul(fundamental_period));
    let floor_valid = floor_mult >= lo && floor_mult <= hi;
    let ceil_valid = ceil_mult >= lo && ceil_mult <= hi;
    match (floor_valid, ceil_valid) {
        (true, true) => {
            if clamped.saturating_sub(floor_mult) < ceil_mult.saturating_sub(clamped) {
                floor_mult
            } else {
                ceil_mult
            }
        }
        (true, false) => floor_mult,
        (false, true) => ceil_mult,
        (false, false) => {
            if default_period >= lo && default_period <= hi {
                default_period
            } else {
                clamped
            }
        }
    }
}

pub fn clamp_coreaudio_buffer_frames(preferred: u32, min_frames: u32, max_frames: u32) -> u32 {
    if min_frames == 0 && max_frames == 0 {
        return preferred.max(1);
    }
    let lo = min_frames.max(1);
    let hi = max_frames.max(lo);
    preferred.clamp(lo, hi)
}

pub fn format_pipewire_latency_prop(preferred_frames: u32, sample_rate: u32) -> String {
    let frames = preferred_frames.clamp(32, 2048);
    let rate = if sample_rate == 0 {
        48_000
    } else {
        sample_rate
    };
    format!("{frames}/{rate}")
}

pub fn build_spa_audio_raw_pod(sample_rate: u32, channels: u16) -> [u8; 136] {
    const SPA_TYPE_ID: u32 = 3;
    const SPA_TYPE_INT: u32 = 4;
    const SPA_TYPE_OBJECT: u32 = 15;
    const SPA_TYPE_OBJECT_FORMAT: u32 = 0x0004_0003;
    const SPA_PARAM_ENUM_FORMAT: u32 = 3;
    const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
    const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
    const SPA_FORMAT_AUDIO_FORMAT: u32 = 0x0001_0001;
    const SPA_FORMAT_AUDIO_RATE: u32 = 0x0001_0003;
    const SPA_FORMAT_AUDIO_CHANNELS: u32 = 0x0001_0004;
    const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
    const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
    const SPA_AUDIO_FORMAT_F32_LE: u32 = 0x0000_011b;

    let mut out = [0u8; 136];
    let words: [u32; 34] = [
        128,
        SPA_TYPE_OBJECT,
        SPA_TYPE_OBJECT_FORMAT,
        SPA_PARAM_ENUM_FORMAT,
        SPA_FORMAT_MEDIA_TYPE,
        0,
        4,
        SPA_TYPE_ID,
        SPA_MEDIA_TYPE_AUDIO,
        0,
        SPA_FORMAT_MEDIA_SUBTYPE,
        0,
        4,
        SPA_TYPE_ID,
        SPA_MEDIA_SUBTYPE_RAW,
        0,
        SPA_FORMAT_AUDIO_FORMAT,
        0,
        4,
        SPA_TYPE_ID,
        SPA_AUDIO_FORMAT_F32_LE,
        0,
        SPA_FORMAT_AUDIO_RATE,
        0,
        4,
        SPA_TYPE_INT,
        sample_rate,
        0,
        SPA_FORMAT_AUDIO_CHANNELS,
        0,
        4,
        SPA_TYPE_INT,
        u32::from(channels),
        0,
    ];
    for (idx, word) in words.iter().enumerate() {
        let start = idx * 4;
        out[start..start + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

pub fn downmix_or_expand_stereo(interleaved_stereo: &[f32], out: &mut [f32], out_channels: u16) {
    let ch = usize::from(out_channels);
    if ch == 0 {
        return;
    }
    let frames = (interleaved_stereo.len() / 2).min(out.len() / ch);
    if frames == 0 {
        return;
    }
    match ch {
        1 => {
            for i in 0..frames {
                let l = interleaved_stereo[i * 2];
                let r = interleaved_stereo[i * 2 + 1];
                out[i] = 0.5 * (l + r);
            }
        }
        2 => {
            let count = frames * 2;
            out[..count].copy_from_slice(&interleaved_stereo[..count]);
        }
        _ => {
            for i in 0..frames {
                let base = i * ch;
                out[base] = interleaved_stereo[i * 2];
                out[base + 1] = interleaved_stereo[i * 2 + 1];
                out[base + 2..base + ch].fill(0.0);
            }
        }
    }
}
