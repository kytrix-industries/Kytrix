use std::{f64::consts::PI, sync::LazyLock};

use fearless_simd::{Level, Select, Simd, SimdBase, SimdFloat, dispatch};

pub const MAX_RESAMPLED_FRAMES: usize = 48_000 * 60;

const TAPS: usize = 16;
const HALF_TAPS: isize = 8;
const RADIUS: f64 = 8.0;
const PHASES: usize = 256;
const STEREO_TAPS: usize = TAPS * 2;

static SIMD_LEVEL: LazyLock<Level> = LazyLock::new(Level::new);

#[inline]
pub fn active_simd_level() -> Level {
    *SIMD_LEVEL
}

#[inline]
fn sanitize_unit_f32(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

fn first_audible_sample_offset(samples_stereo: &[f32], threshold: f32) -> Option<usize> {
    let thr = if threshold.is_finite() && threshold > 0.0 {
        threshold
    } else {
        0.0
    };
    let usable = (samples_stereo.len() / 2) * 2;
    let slice = &samples_stereo[..usable];
    for (frame_idx, pair) in slice.as_chunks::<2>().0.iter().enumerate() {
        let l = pair[0];
        let r = pair[1];
        if (l.is_finite() && l.abs() > thr) || (r.is_finite() && r.abs() > thr) {
            return Some(frame_idx * 2);
        }
    }
    None
}

pub fn trim_leading_silence_in_place(samples_stereo: &mut Vec<f32>, threshold: f32) {
    trim_leading_silence_tail(samples_stereo, 0, threshold);
}

pub(crate) fn trim_leading_silence_tail(
    samples_stereo: &mut Vec<f32>,
    start: usize,
    threshold: f32,
) {
    let tail_len = samples_stereo.len().saturating_sub(start);
    let usable_len = (tail_len / 2) * 2;
    let usable_end = start + usable_len;
    match first_audible_sample_offset(&samples_stereo[start..usable_end], threshold) {
        Some(offset) => {
            if offset > 0 {
                samples_stereo.copy_within(start + offset..usable_end, start);
            }
            samples_stereo.truncate(usable_end - offset);
        }
        None => samples_stereo.truncate(start),
    }
}

#[derive(Clone, Debug)]
pub struct SincResamplerLut {
    src_rate: u32,
    dst_rate: u32,
    ratio: f64,
    weights_stereo: Box<[f32]>,
}

impl SincResamplerLut {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let eff_src = src_rate.max(1);
        let eff_dst = dst_rate.max(1);
        let ratio = f64::from(eff_src) / f64::from(eff_dst);
        let cutoff = (f64::from(eff_dst) / f64::from(eff_src)).min(1.0);

        let mut weights_stereo = vec![0.0f32; (PHASES + 1) * STEREO_TAPS];
        let mut row_f64 = [0.0f64; TAPS];
        for p in 0..=PHASES {
            let frac = (p as f64) / (PHASES as f64);
            let mut w_sum = 0.0f64;
            for (k, slot) in row_f64.iter_mut().enumerate() {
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
            let inv = if w_sum.abs() > 1e-12 {
                1.0 / w_sum
            } else {
                1.0
            };
            let dst_row = &mut weights_stereo[p * STEREO_TAPS..(p + 1) * STEREO_TAPS];
            for (k, &w) in row_f64.iter().enumerate() {
                let wf = (w * inv) as f32;
                dst_row[k * 2] = wf;
                dst_row[k * 2 + 1] = wf;
            }
        }

        Self {
            src_rate: eff_src,
            dst_rate: eff_dst,
            ratio,
            weights_stereo: weights_stereo.into_boxed_slice(),
        }
    }

    pub fn estimated_output_frames(&self, src_frames: usize) -> usize {
        if src_frames == 0 {
            return 0;
        }
        let raw = ((src_frames as f64 * f64::from(self.dst_rate)) / f64::from(self.src_rate))
            .round()
            .max(1.0);
        if !raw.is_finite() {
            MAX_RESAMPLED_FRAMES
        } else {
            (raw as usize).min(MAX_RESAMPLED_FRAMES)
        }
    }

    pub fn resample_stereo_into(&self, src: &[f32], out: &mut Vec<f32>) {
        self.resample_stereo_into_with_level(active_simd_level(), src, out);
    }

    pub fn resample_stereo_into_with_level(&self, level: Level, src: &[f32], out: &mut Vec<f32>) {
        let src_frames = src.len() / 2;
        if src_frames == 0 {
            return;
        }
        let dst_frames = self.estimated_output_frames(src_frames);
        out.reserve(dst_frames * 2);

        let max_idx = (src_frames - 1) as isize;
        let min_interior_center = HALF_TAPS - 1;
        let max_interior_center = max_idx - HALF_TAPS;
        let has_interior = min_interior_center <= max_interior_center;

        let interior_start = if has_interior {
            let mut f = ((min_interior_center as f64) / self.ratio).ceil().max(0.0) as usize;
            f = f.min(dst_frames);
            while f < dst_frames
                && (((f as f64) * self.ratio).floor() as isize) < min_interior_center
            {
                f += 1;
            }
            f
        } else {
            dst_frames
        };

        let interior_end = if has_interior && interior_start < dst_frames {
            let mut f = (((max_interior_center + 1) as f64) / self.ratio)
                .floor()
                .max(0.0) as usize;
            f = f.min(dst_frames);
            while f > interior_start
                && (((f - 1) as f64) * self.ratio).floor() as isize > max_interior_center
            {
                f -= 1;
            }
            while f < dst_frames
                && (((f as f64) * self.ratio).floor() as isize) <= max_interior_center
            {
                f += 1;
            }
            f.max(interior_start)
        } else {
            interior_start
        };

        for out_frame in 0..interior_start {
            self.resample_edge_frame(src, max_idx, out_frame, out);
        }

        if interior_start < interior_end {
            dispatch!(level, simd => {
                resample_interior_simd(
                    simd,
                    src,
                    &self.weights_stereo,
                    self.ratio,
                    interior_start..interior_end,
                    out,
                )
            });
        }

        for out_frame in interior_end..dst_frames {
            self.resample_edge_frame(src, max_idx, out_frame, out);
        }
    }

    #[inline]
    fn resample_edge_frame(
        &self,
        src: &[f32],
        max_idx: isize,
        out_frame: usize,
        out: &mut Vec<f32>,
    ) {
        let pos = (out_frame as f64) * self.ratio;
        let center = pos.floor() as isize;
        let frac = pos - (center as f64);
        let phase_idx = ((frac * (PHASES as f64)).round() as usize).min(PHASES);
        let weights = &self.weights_stereo[phase_idx * STEREO_TAPS..(phase_idx + 1) * STEREO_TAPS];

        let mut acc_l = 0.0f32;
        let mut acc_r = 0.0f32;
        for k in 0..TAPS {
            let w = weights[k * 2];
            let tap_idx = center + (k as isize) + (1 - HALF_TAPS);
            let clamped_idx = tap_idx.clamp(0, max_idx) as usize;
            acc_l = src[clamped_idx * 2].mul_add(w, acc_l);
            acc_r = src[clamped_idx * 2 + 1].mul_add(w, acc_r);
        }
        out.push(sanitize_unit_f32(acc_l));
        out.push(sanitize_unit_f32(acc_r));
    }
}

fn resample_interior_simd<S: Simd>(
    simd: S,
    src: &[f32],
    weights_stereo: &[f32],
    ratio: f64,
    frame_range: std::ops::Range<usize>,
    out: &mut Vec<f32>,
) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f32s::LEN;
            for out_frame in frame_range {
                let pos = (out_frame as f64) * ratio;
                let center = pos.floor() as isize;
                let frac = pos - (center as f64);
                let phase_idx = ((frac * (PHASES as f64)).round() as usize).min(PHASES);
                let w32 = &weights_stereo[phase_idx * STEREO_TAPS..(phase_idx + 1) * STEREO_TAPS];
                let base_sample = ((center + (1 - HALF_TAPS)) as usize) * 2;
                let window = &src[base_sample..base_sample + STEREO_TAPS];

                let mut acc = S::f32s::splat(simd, 0.0);
                let mut offset = 0usize;
                while offset + lanes <= STEREO_TAPS {
                    let s = S::f32s::from_slice(simd, &window[offset..offset + lanes]);
                    let w = S::f32s::from_slice(simd, &w32[offset..offset + lanes]);
                    acc = s.mul_add(w, acc);
                    offset += lanes;
                }
                let acc_slice = acc.as_slice();
                let mut acc_l = 0.0f32;
                let mut acc_r = 0.0f32;
                let mut lane = 0usize;
                while lane + 1 < lanes {
                    acc_l += acc_slice[lane];
                    acc_r += acc_slice[lane + 1];
                    lane += 2;
                }
                out.push(sanitize_unit_f32(acc_l));
                out.push(sanitize_unit_f32(acc_r));
            }
        },
    );
}

pub fn resample_stereo_interleaved(src: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let usable = (src.len() / 2) * 2;
    if src_rate == dst_rate {
        return src[..usable]
            .iter()
            .copied()
            .map(sanitize_unit_f32)
            .collect();
    }
    if usable == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let lut = SincResamplerLut::new(src_rate, dst_rate);
    let mut out = Vec::with_capacity(lut.estimated_output_frames(usable / 2) * 2);
    lut.resample_stereo_into(&src[..usable], &mut out);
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
    let d = abs - THRESHOLD;
    let limited = THRESHOLD + (HEADROOM * d) / (HEADROOM + d);
    limited.min(1.0).copysign(x)
}

#[inline]
pub fn soft_limit_slice(samples: &mut [f32]) {
    soft_limit_slice_with_level(active_simd_level(), samples);
}

pub fn soft_limit_slice_with_level(level: Level, samples: &mut [f32]) {
    dispatch!(level, simd => soft_limit_simd_impl(simd, samples));
}

fn soft_limit_simd_impl<S: Simd>(simd: S, samples: &mut [f32]) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f32s::LEN;
            let chunks = samples.len() / lanes;
            let thr = S::f32s::splat(simd, 0.75);
            let headroom = S::f32s::splat(simd, 0.25);
            let one = S::f32s::splat(simd, 1.0);
            let zero = S::f32s::splat(simd, 0.0);
            let mut idx = 0usize;
            for _ in 0..chunks {
                let v = S::f32s::from_slice(simd, &samples[idx..idx + lanes]);
                let abs = v.abs();
                let d = (abs - thr).max(zero);
                let limited = (thr + (headroom * d) / (headroom + d))
                    .min_precise(one)
                    .copysign(v);
                let finite_res = abs.simd_le(thr).select(v, limited);
                let non_finite_res = v.is_infinite().select(one.copysign(v), zero);
                let out = v.is_finite().select(finite_res, non_finite_res);
                out.store_slice(&mut samples[idx..idx + lanes]);
                idx += lanes;
            }
            for s in &mut samples[idx..] {
                *s = soft_limit(*s);
            }
        },
    );
}

#[inline]
pub fn mix_add_scaled_f32(dst: &mut [f32], src: &[f32], gain: f32) {
    mix_add_scaled_f32_with_level(active_simd_level(), dst, src, gain);
}

pub fn mix_add_scaled_f32_with_level(level: Level, dst: &mut [f32], src: &[f32], gain: f32) {
    let n = dst.len().min(src.len());
    dispatch!(level, simd => mix_add_scaled_simd_impl(simd, &mut dst[..n], &src[..n], gain));
}

fn mix_add_scaled_simd_impl<S: Simd>(simd: S, dst: &mut [f32], src: &[f32], gain: f32) {
    simd.vectorize(
        #[inline(always)]
        || {
            let lanes = S::f32s::LEN;
            let chunks = dst.len() / lanes;
            let g = S::f32s::splat(simd, gain);
            let mut idx = 0usize;
            for _ in 0..chunks {
                let d = S::f32s::from_slice(simd, &dst[idx..idx + lanes]);
                let s = S::f32s::from_slice(simd, &src[idx..idx + lanes]);
                s.mul_add(g, d).store_slice(&mut dst[idx..idx + lanes]);
                idx += lanes;
            }
            for i in idx..dst.len() {
                dst[i] = src[i].mul_add(gain, dst[i]);
            }
        },
    );
}

#[inline]
pub fn volume_percent_to_gain(percent: u8) -> f32 {
    let normalized = f32::from(percent.min(100)) / 100.0;
    normalized * normalized
}
