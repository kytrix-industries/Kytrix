use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use crossbeam_queue::ArrayQueue;
use platform_audio::api::RenderStatus;

use crate::{
    catalog::SoundBankSnapshot,
    dsp::{mix_add_scaled_f32, soft_limit_slice},
    types::{AudioPriority, PlayRequest},
};

pub const MAX_VOICES: usize = 32;
const DEFERRED_RECLAIM_SLOTS: usize = 4;
const RENDER_CHUNK_FRAMES: usize = 128;
const SOFT_LIMIT_THRESHOLD: f32 = 0.75;

#[inline]
fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() { gain.max(0.0) } else { 0.0 }
}

#[inline]
fn compute_effective_gain(master: f32, alerts: f32, muted: bool) -> f32 {
    if muted {
        0.0
    } else {
        sanitize_gain(sanitize_gain(master) * sanitize_gain(alerts))
    }
}

pub struct SharedGains {
    effective_gain: AtomicU32,
    muted: AtomicBool,
    stop_generation: AtomicU64,
}

impl SharedGains {
    pub fn new(master: f32, alerts: f32, muted: bool) -> Self {
        let effective = compute_effective_gain(master, alerts, muted);
        Self {
            effective_gain: AtomicU32::new(effective.to_bits()),
            muted: AtomicBool::new(muted),
            stop_generation: AtomicU64::new(0),
        }
    }

    pub fn set_gains(&self, master: f32, alerts: f32, muted: bool) {
        let effective = compute_effective_gain(master, alerts, muted);
        self.effective_gain
            .store(effective.to_bits(), Ordering::Release);
        self.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn trigger_stop_all(&self) -> u64 {
        self.stop_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn stop_generation(&self) -> u64 {
        self.stop_generation.load(Ordering::Acquire)
    }

    pub fn target_gain(&self) -> f32 {
        f32::from_bits(self.effective_gain.load(Ordering::Acquire))
    }
}

#[derive(Clone, Copy)]
struct VoiceSlot {
    gain: f32,
    frame_pos: u32,
    age: u32,
    preset_idx: u16,
    priority: AudioPriority,
}

const _: () = assert!(std::mem::size_of::<VoiceSlot>() == 16);

impl VoiceSlot {
    const fn empty() -> Self {
        Self {
            gain: 0.0,
            frame_pos: 0,
            age: 0,
            preset_idx: 0,
            priority: AudioPriority::Low,
        }
    }
}

pub struct RtMixer {
    active_bank: Arc<SoundBankSnapshot>,
    cmd_rx: Arc<ArrayQueue<PlayRequest>>,
    bank_rx: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    reclaim_tx: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    deferred_reclaim: [Option<Arc<SoundBankSnapshot>>; DEFERRED_RECLAIM_SLOTS],
    has_deferred: bool,
    shared_gains: Arc<SharedGains>,
    last_stop_generation: u64,
    voices: [VoiceSlot; MAX_VOICES],
    active_mask: u32,
    next_age: u32,
    smoothed_gain: f32,
    cached_sample_rate: u32,
    cached_alpha: f32,
    last_reported_voices: usize,
    active_voices_metric: Arc<AtomicUsize>,
}

impl RtMixer {
    pub fn new(
        initial_bank: Arc<SoundBankSnapshot>,
        cmd_rx: Arc<ArrayQueue<PlayRequest>>,
        bank_rx: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
        reclaim_tx: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
        shared_gains: Arc<SharedGains>,
        active_voices_metric: Arc<AtomicUsize>,
    ) -> Self {
        let smoothed_gain = shared_gains.target_gain();
        let last_stop_generation = shared_gains.stop_generation();
        let initial_rate = initial_bank.sample_rate().max(1);
        active_voices_metric.store(0, Ordering::Relaxed);
        Self {
            active_bank: initial_bank,
            cmd_rx,
            bank_rx,
            reclaim_tx,
            deferred_reclaim: [const { None }; DEFERRED_RECLAIM_SLOTS],
            has_deferred: false,
            shared_gains,
            last_stop_generation,
            voices: [VoiceSlot::empty(); MAX_VOICES],
            active_mask: 0,
            next_age: 0,
            smoothed_gain,
            cached_sample_rate: initial_rate,
            cached_alpha: smoothing_alpha(initial_rate),
            last_reported_voices: 0,
            active_voices_metric,
        }
    }

    pub fn render_interleaved(&mut self, out_stereo: &mut [f32], sample_rate: u32) -> RenderStatus {
        if self.has_deferred {
            self.flush_deferred_reclaim();
        }

        let frames = out_stereo.len() / 2;
        if frames == 0 {
            return RenderStatus::Silent;
        }

        let target_gain = self.shared_gains.target_gain();
        let converged = (target_gain - self.smoothed_gain).abs() <= 1e-6;
        let current_stop_gen = self.shared_gains.stop_generation();
        let stop_requested = current_stop_gen != self.last_stop_generation;

        if self.cmd_rx.is_empty()
            && self.bank_rx.is_empty()
            && !stop_requested
            && self.active_mask == 0
            && converged
        {
            self.smoothed_gain = target_gain;
            self.report_active_voices(0);
            return RenderStatus::Silent;
        }

        self.drain_bank_updates();

        if stop_requested {
            self.active_mask = 0;
            self.last_stop_generation = current_stop_gen;
        }
        while let Some(req) = self.cmd_rx.pop() {
            if req.stop_generation == self.last_stop_generation {
                self.trigger_voice(req);
            }
        }

        if self.active_mask == 0 {
            if converged {
                self.smoothed_gain = target_gain;
            } else {
                let alpha = self.alpha_for_rate(sample_rate);
                self.smoothed_gain =
                    advance_gain_block(self.smoothed_gain, target_gain, alpha, frames);
            }
            self.report_active_voices(0);
            return RenderStatus::Silent;
        }

        let usable_samples = frames * 2;
        out_stereo[..usable_samples].fill(0.0);

        let mut frame_offset = 0usize;
        let mut any_mixed = false;
        while frame_offset < frames {
            let chunk_frames = (frames - frame_offset).min(RENDER_CHUNK_FRAMES);
            let steady_state = (target_gain - self.smoothed_gain).abs() <= 1e-6;
            let out_chunk = &mut out_stereo[frame_offset * 2..(frame_offset + chunk_frames) * 2];
            let mut peak_bound = 0.0f32;

            if steady_state {
                self.smoothed_gain = target_gain;
                let mut mask = self.active_mask;
                while mask != 0 {
                    let idx = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let slot = &mut self.voices[idx];
                    let Some(clip) = self.active_bank.clip(slot.preset_idx) else {
                        self.active_mask &= !(1u32 << idx);
                        continue;
                    };
                    let clip_frames = clip.len() / 2;
                    let pos = slot.frame_pos as usize;
                    if pos >= clip_frames {
                        self.active_mask &= !(1u32 << idx);
                        continue;
                    }
                    let avail = clip_frames - pos;
                    let mix_frames = chunk_frames.min(avail);
                    let g = slot.gain * target_gain;
                    if g > 0.0 {
                        let mix_samples = mix_frames * 2;
                        let src = &clip[pos * 2..pos * 2 + mix_samples];
                        mix_add_scaled_f32(&mut out_chunk[..mix_samples], src, g);
                        peak_bound += g;
                        any_mixed = true;
                    }
                    let next_pos = pos + mix_frames;
                    slot.frame_pos = next_pos as u32;
                    if next_pos >= clip_frames {
                        self.active_mask &= !(1u32 << idx);
                    }
                }
            } else {
                let alpha = self.alpha_for_rate(sample_rate);
                let mut env = [0.0f32; RENDER_CHUNK_FRAMES];
                let env_peak = fill_gain_envelope(
                    &mut env[..chunk_frames],
                    &mut self.smoothed_gain,
                    target_gain,
                    alpha,
                );
                let mut mask = self.active_mask;
                while mask != 0 {
                    let idx = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let slot = &mut self.voices[idx];
                    let Some(clip) = self.active_bank.clip(slot.preset_idx) else {
                        self.active_mask &= !(1u32 << idx);
                        continue;
                    };
                    let clip_frames = clip.len() / 2;
                    let pos = slot.frame_pos as usize;
                    if pos >= clip_frames {
                        self.active_mask &= !(1u32 << idx);
                        continue;
                    }
                    let avail = clip_frames - pos;
                    let mix_frames = chunk_frames.min(avail);
                    let voice_gain = slot.gain;
                    if voice_gain > 0.0 {
                        let mix_samples = mix_frames * 2;
                        let src = &clip[pos * 2..pos * 2 + mix_samples];
                        let out_pairs = out_chunk[..mix_samples].as_chunks_mut::<2>().0;
                        let src_pairs = src.as_chunks::<2>().0;
                        for ((out_pair, src_pair), &env_g) in
                            out_pairs.iter_mut().zip(src_pairs).zip(&env[..mix_frames])
                        {
                            let g = voice_gain * env_g;
                            out_pair[0] = src_pair[0].mul_add(g, out_pair[0]);
                            out_pair[1] = src_pair[1].mul_add(g, out_pair[1]);
                        }
                        peak_bound += voice_gain * env_peak;
                        any_mixed = true;
                    }
                    let next_pos = pos + mix_frames;
                    slot.frame_pos = next_pos as u32;
                    if next_pos >= clip_frames {
                        self.active_mask &= !(1u32 << idx);
                    }
                }
            }

            if peak_bound > SOFT_LIMIT_THRESHOLD {
                soft_limit_slice(out_chunk);
            }

            frame_offset += chunk_frames;
        }

        self.report_active_voices(self.active_voice_count());
        if any_mixed {
            RenderStatus::Active
        } else {
            RenderStatus::Silent
        }
    }

    pub fn active_voice_count(&self) -> usize {
        self.active_mask.count_ones() as usize
    }

    pub fn bank_sample_rate(&self) -> u32 {
        self.active_bank.sample_rate()
    }

    pub fn deferred_reclaim_count(&self) -> usize {
        self.deferred_reclaim.iter().filter(|s| s.is_some()).count()
    }

    #[inline]
    fn report_active_voices(&mut self, count: usize) {
        if count != self.last_reported_voices {
            self.last_reported_voices = count;
            self.active_voices_metric.store(count, Ordering::Relaxed);
        }
    }

    #[inline]
    fn alpha_for_rate(&mut self, sample_rate: u32) -> f32 {
        let rate = sample_rate.max(1);
        if rate != self.cached_sample_rate {
            self.cached_sample_rate = rate;
            self.cached_alpha = smoothing_alpha(rate);
        }
        self.cached_alpha
    }

    #[inline]
    fn has_reclaim_capacity(&self) -> bool {
        !self.reclaim_tx.is_full() || self.deferred_reclaim.iter().any(Option::is_none)
    }

    fn drain_bank_updates(&mut self) {
        let original_rate = self.active_bank.sample_rate().max(1);
        let mut swapped = false;
        while self.has_reclaim_capacity() {
            let Some(new_bank) = self.bank_rx.pop() else {
                break;
            };
            let old_bank = std::mem::replace(&mut self.active_bank, new_bank);
            self.push_reclaim(old_bank);
            swapped = true;
        }
        if swapped {
            let final_rate = self.active_bank.sample_rate().max(1);
            if original_rate != final_rate {
                let mut mask = self.active_mask;
                while mask != 0 {
                    let idx = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let slot = &mut self.voices[idx];
                    let scaled = (u128::from(slot.frame_pos) * u128::from(final_rate))
                        / u128::from(original_rate);
                    slot.frame_pos = scaled.min(u128::from(u32::MAX)) as u32;
                }
            }
        }
    }

    fn trigger_voice(&mut self, req: PlayRequest) {
        let Some(clip) = self.active_bank.clip(req.preset_idx) else {
            return;
        };
        if clip.len() < 2 {
            return;
        }

        let target_idx = if self.active_mask != u32::MAX {
            (!self.active_mask).trailing_zeros() as usize
        } else {
            let mut victim_idx = None;
            let mut victim_priority = AudioPriority::Critical;
            let mut victim_age_span = 0u32;
            for (idx, slot) in self.voices.iter().enumerate() {
                if slot.priority <= req.priority {
                    let age_span = self.next_age.wrapping_sub(slot.age);
                    let is_better = match victim_idx {
                        None => true,
                        Some(_) => {
                            slot.priority < victim_priority
                                || (slot.priority == victim_priority && age_span > victim_age_span)
                        }
                    };
                    if is_better {
                        victim_priority = slot.priority;
                        victim_age_span = age_span;
                        victim_idx = Some(idx);
                    }
                }
            }
            let Some(idx) = victim_idx else {
                return;
            };
            idx
        };

        self.next_age = self.next_age.wrapping_add(1);
        self.voices[target_idx] = VoiceSlot {
            gain: sanitize_gain(req.gain),
            frame_pos: 0,
            age: self.next_age,
            preset_idx: req.preset_idx,
            priority: req.priority,
        };
        self.active_mask |= 1u32 << target_idx;
    }

    fn push_reclaim(&mut self, bank: Arc<SoundBankSnapshot>) {
        self.flush_deferred_reclaim();
        if let Err(returned) = self.reclaim_tx.push(bank) {
            for slot in &mut self.deferred_reclaim {
                if slot.is_none() {
                    *slot = Some(returned);
                    self.has_deferred = true;
                    return;
                }
            }
        }
    }

    fn flush_deferred_reclaim(&mut self) {
        let mut remaining = false;
        for slot in &mut self.deferred_reclaim {
            if let Some(pending) = slot.take()
                && let Err(returned) = self.reclaim_tx.push(pending)
            {
                *slot = Some(returned);
                remaining = true;
            }
        }
        self.has_deferred = remaining;
    }
}

#[inline]
fn smoothing_alpha(sample_rate: u32) -> f32 {
    let tau_samples = (sample_rate.max(1) as f32) * 0.005;
    1.0 - (-1.0 / tau_samples).exp()
}

#[inline]
fn advance_gain_block(current: f32, target: f32, alpha: f32, frames: usize) -> f32 {
    if (target - current).abs() <= 1e-6 {
        return target;
    }
    let decay = (1.0 - alpha).powi(frames.min(i32::MAX as usize) as i32);
    let next = target + (current - target) * decay;
    if (target - next).abs() <= 1e-6 {
        target
    } else {
        next
    }
}

#[inline]
fn fill_gain_envelope(out: &mut [f32], current: &mut f32, target: f32, alpha: f32) -> f32 {
    let mut g = *current;
    let mut peak = g;
    for slot in out {
        g += (target - g) * alpha;
        peak = peak.max(g);
        *slot = g;
    }
    if (target - g).abs() <= 1e-6 {
        g = target;
        peak = peak.max(g);
    }
    *current = g;
    peak
}
