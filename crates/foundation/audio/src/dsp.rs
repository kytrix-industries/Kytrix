use std::f64::consts::PI;

fn first_audible_sample_offset(samples_stereo: &[f32], threshold: f32) -> Option<usize> {
    let thr = threshold.max(0.0);
    let usable = (samples_stereo.len() / 2) * 2;
    let slice = &samples_stereo[..usable];
    for (frame_idx, pair) in slice.as_chunks::<2>().0.iter().enumerate() {
        if pair[0].abs() > thr || pair[1].abs() > thr {
            return Some(frame_idx * 2);
        }
    }
    None
}

pub fn trim_leading_silence(samples_stereo: &[f32], _sample_rate: u32, threshold: f32) -> Vec<f32> {
    let usable = (samples_stereo.len() / 2) * 2;
    match first_audible_sample_offset(&samples_stereo[..usable], threshold) {
        Some(offset) => samples_stereo[offset..usable].to_vec(),
        None => Vec::new(),
    }
}

pub fn trim_leading_silence_in_place(samples_stereo: &mut Vec<f32>, threshold: f32) {
    let usable = (samples_stereo.len() / 2) * 2;
    match first_audible_sample_offset(&samples_stereo[..usable], threshold) {
        Some(offset) => {
            if offset > 0 {
                samples_stereo.copy_within(offset..usable, 0);
            }
            samples_stereo.truncate(usable - offset);
        }
        None => samples_stereo.clear(),
    }
}

pub fn resample_stereo_interleaved(src: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if src_rate == dst_rate {
        let usable = (src.len() / 2) * 2;
        return src[..usable].to_vec();
    }
    let src_frames = src.len() / 2;
    if src_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }

    let dst_frames = ((src_frames as f64 * f64::from(dst_rate)) / f64::from(src_rate))
        .round()
        .max(1.0) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);

    const TAPS: usize = 16;
    const HALF_TAPS: isize = 8;
    const RADIUS: f64 = 8.0;
    const PHASES: usize = 256;

    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    let cutoff = (f64::from(dst_rate) / f64::from(src_rate)).min(1.0);
    let max_idx = (src_frames - 1) as isize;

    let mut lut = vec![0.0f64; (PHASES + 1) * TAPS];
    for p in 0..=PHASES {
        let frac = (p as f64) / (PHASES as f64);
        let mut w_sum = 0.0f64;
        let row = &mut lut[p * TAPS..(p + 1) * TAPS];
        for (k, slot) in row.iter_mut().enumerate() {
            let offset = (k as isize) + (1 - HALF_TAPS);
            let dx = (offset as f64) - frac;
            let sinc_arg = cutoff * dx;
            let sinc = if sinc_arg.abs() < 1e-9 {
                1.0
            } else {
                let x = PI * sinc_arg;
                x.sin() / x
            };
            let u = (dx + RADIUS) / (2.0 * RADIUS);
            let window = if (0.0..=1.0).contains(&u) {
                0.42 - 0.5 * (2.0 * PI * u).cos() + 0.08 * (4.0 * PI * u).cos()
            } else {
                0.0
            };
            let w = cutoff * sinc * window;
            *slot = w;
            w_sum += w;
        }
        if w_sum.abs() > 1e-12 {
            let inv = 1.0 / w_sum;
            for slot in row {
                *slot *= inv;
            }
        }
    }

    for out_frame in 0..dst_frames {
        let pos = (out_frame as f64) * ratio;
        let center = pos.floor() as isize;
        let frac = pos - (center as f64);
        let phase_idx = ((frac * (PHASES as f64)).round() as usize).min(PHASES);
        let weights = &lut[phase_idx * TAPS..(phase_idx + 1) * TAPS];

        let mut acc_l = 0.0f64;
        let mut acc_r = 0.0f64;
        for (k, &w) in weights.iter().enumerate() {
            let tap_idx = center + (k as isize) + (1 - HALF_TAPS);
            let clamped_idx = tap_idx.clamp(0, max_idx) as usize;
            acc_l += f64::from(src[clamped_idx * 2]) * w;
            acc_r += f64::from(src[clamped_idx * 2 + 1]) * w;
        }
        out.push((acc_l as f32).clamp(-1.0, 1.0));
        out.push((acc_r as f32).clamp(-1.0, 1.0));
    }

    out
}

#[inline]
pub fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return if x.is_sign_negative() && x.is_infinite() {
            -1.0
        } else if x.is_infinite() {
            1.0
        } else {
            0.0
        };
    }
    const THRESHOLD: f32 = 0.75;
    const HEADROOM: f32 = 0.25;
    let abs = x.abs();
    if abs <= THRESHOLD {
        return x;
    }
    let excess = (abs - THRESHOLD) / HEADROOM;
    let limited = THRESHOLD + HEADROOM * (excess / (1.0 + excess));
    limited.min(1.0).copysign(x)
}

#[inline]
pub fn volume_percent_to_gain(percent: u8) -> f32 {
    let normalized = f32::from(percent.min(100)) / 100.0;
    normalized * normalized
}
