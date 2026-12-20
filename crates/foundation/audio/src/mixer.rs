use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use crossbeam_queue::ArrayQueue;
use platform_audio::api::RenderStatus;

use crate::{
    catalog::SoundBankSnapshot,
    dsp::soft_limit,
    types::{AudioBus, AudioPriority, PlayRequest},
};

pub const MAX_VOICES: usize = 32;
const DEFERRED_RECLAIM_SLOTS: usize = 4;
const RENDER_CHUNK_FRAMES: usize = 128;

pub struct SharedGains {
    master_gain: AtomicU32,
    alerts_gain: AtomicU32,
    ui_gain: AtomicU32,
    muted: AtomicBool,
    stop_generation: AtomicU64,
}

impl SharedGains {
    pub fn new(master: f32, alerts: f32, ui: f32, muted: bool) -> Self {
        Self {
            master_gain: AtomicU32::new(master.to_bits()),
            alerts_gain: AtomicU32::new(alerts.to_bits()),
            ui_gain: AtomicU32::new(ui.to_bits()),
            muted: AtomicBool::new(muted),
            stop_generation: AtomicU64::new(0),
        }
    }

    pub fn set_gains(&self, master: f32, alerts: f32, ui: f32, muted: bool) {
        self.master_gain.store(master.to_bits(), Ordering::Release);
        self.alerts_gain.store(alerts.to_bits(), Ordering::Release);
        self.ui_gain.store(ui.to_bits(), Ordering::Release);
        self.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn trigger_stop_all(&self) {
        self.stop_generation.fetch_add(1, Ordering::Release);
    }

    pub fn stop_generation(&self) -> u64 {
        self.stop_generation.load(Ordering::Acquire)
    }

    pub fn bus_target_gain(&self, bus: AudioBus) -> f32 {
        if self.is_muted() {
            return 0.0;
        }
        let master = f32::from_bits(self.master_gain.load(Ordering::Acquire));
        let bus_gain = match bus {
            AudioBus::Alerts => f32::from_bits(self.alerts_gain.load(Ordering::Acquire)),
            AudioBus::Ui => f32::from_bits(self.ui_gain.load(Ordering::Acquire)),
        };
        master * bus_gain
    }
}

#[derive(Clone, Copy)]
struct VoiceSlot {
    active: bool,
    preset_idx: u16,
    bus: AudioBus,
    priority: AudioPriority,
    gain: f32,
    frame_pos: usize,
    age: u64,
}

impl VoiceSlot {
    const fn empty() -> Self {
        Self {
            active: false,
            preset_idx: 0,
            bus: AudioBus::Alerts,
            priority: AudioPriority::Low,
            gain: 0.0,
            frame_pos: 0,
            age: 0,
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
    next_age: u64,
    smoothed_alerts_gain: f32,
    smoothed_ui_gain: f32,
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
        let smoothed_alerts_gain = shared_gains.bus_target_gain(AudioBus::Alerts);
        let smoothed_ui_gain = shared_gains.bus_target_gain(AudioBus::Ui);
        let last_stop_generation = shared_gains.stop_generation();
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
            next_age: 0,
            smoothed_alerts_gain,
            smoothed_ui_gain,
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

        let target_alerts = self.shared_gains.bus_target_gain(AudioBus::Alerts);
        let target_ui = self.shared_gains.bus_target_gain(AudioBus::Ui);
        let alerts_converged = (target_alerts - self.smoothed_alerts_gain).abs() <= 1e-6;
        let ui_converged = (target_ui - self.smoothed_ui_gain).abs() <= 1e-6;
        let current_stop_gen = self.shared_gains.stop_generation();
        let stop_requested = current_stop_gen != self.last_stop_generation;

        let active_before = self.active_voice_count();
        if self.cmd_rx.is_empty()
            && self.bank_rx.is_empty()
            && !stop_requested
            && active_before == 0
            && alerts_converged
            && ui_converged
        {
            self.smoothed_alerts_gain = target_alerts;
            self.smoothed_ui_gain = target_ui;
            self.active_voices_metric.store(0, Ordering::Relaxed);
            return RenderStatus::Silent;
        }

        while let Some(new_bank) = self.bank_rx.pop() {
            self.swap_active_bank(new_bank);
        }

        if stop_requested {
            while self.cmd_rx.pop().is_some() {}
            for slot in &mut self.voices {
                slot.active = false;
            }
            self.last_stop_generation = current_stop_gen;
        } else {
            while let Some(req) = self.cmd_rx.pop() {
                self.trigger_voice(req);
            }
        }

        let active_after = self.active_voice_count();
        let alpha = smoothing_alpha(sample_rate);
        if active_after == 0 {
            self.smoothed_alerts_gain =
                advance_gain_block(self.smoothed_alerts_gain, target_alerts, alpha, frames);
            self.smoothed_ui_gain =
                advance_gain_block(self.smoothed_ui_gain, target_ui, alpha, frames);
            self.active_voices_metric.store(0, Ordering::Relaxed);
            return RenderStatus::Silent;
        }

        let usable_samples = frames * 2;
        out_stereo[..usable_samples].fill(0.0);

        let mut frame_offset = 0usize;
        while frame_offset < frames {
            let chunk_frames = (frames - frame_offset).min(RENDER_CHUNK_FRAMES);
            let mut alerts_env = [0.0f32; RENDER_CHUNK_FRAMES];
            let mut ui_env = [0.0f32; RENDER_CHUNK_FRAMES];
            fill_gain_envelope(
                &mut alerts_env[..chunk_frames],
                &mut self.smoothed_alerts_gain,
                target_alerts,
                alpha,
            );
            fill_gain_envelope(
                &mut ui_env[..chunk_frames],
                &mut self.smoothed_ui_gain,
                target_ui,
                alpha,
            );

            let out_chunk = &mut out_stereo[frame_offset * 2..(frame_offset + chunk_frames) * 2];

            for slot in &mut self.voices {
                if !slot.active {
                    continue;
                }
                let Some(clip) = self.active_bank.clip(slot.preset_idx) else {
                    slot.active = false;
                    continue;
                };
                let clip_frames = clip.len() / 2;
                if slot.frame_pos >= clip_frames {
                    slot.active = false;
                    continue;
                }
                let avail = clip_frames - slot.frame_pos;
                let mix_frames = chunk_frames.min(avail);
                let src = &clip[slot.frame_pos * 2..(slot.frame_pos + mix_frames) * 2];
                let env = match slot.bus {
                    AudioBus::Alerts => &alerts_env[..mix_frames],
                    AudioBus::Ui => &ui_env[..mix_frames],
                };
                let voice_gain = slot.gain;
                for i in 0..mix_frames {
                    let g = voice_gain * env[i];
                    out_chunk[i * 2] += src[i * 2] * g;
                    out_chunk[i * 2 + 1] += src[i * 2 + 1] * g;
                }
                slot.frame_pos += mix_frames;
                if slot.frame_pos >= clip_frames {
                    slot.active = false;
                }
            }

            for sample in out_chunk {
                *sample = soft_limit(*sample);
            }

            frame_offset += chunk_frames;
        }

        self.active_voices_metric
            .store(self.active_voice_count(), Ordering::Relaxed);
        RenderStatus::Active
    }

    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|slot| slot.active).count()
    }

    pub fn bank_sample_rate(&self) -> u32 {
        self.active_bank.sample_rate()
    }

    pub fn deferred_reclaim_count(&self) -> usize {
        self.deferred_reclaim.iter().filter(|s| s.is_some()).count()
    }

    fn swap_active_bank(&mut self, new_bank: Arc<SoundBankSnapshot>) {
        let old_rate = self.active_bank.sample_rate().max(1);
        let new_rate = new_bank.sample_rate().max(1);
        if old_rate != new_rate {
            for slot in &mut self.voices {
                if slot.active {
                    slot.frame_pos = ((slot.frame_pos as u64 * u64::from(new_rate))
                        / u64::from(old_rate)) as usize;
                }
            }
        }
        let old_bank = std::mem::replace(&mut self.active_bank, new_bank);
        self.push_reclaim(old_bank);
    }

    fn trigger_voice(&mut self, req: PlayRequest) {
        let Some(clip) = self.active_bank.clip(req.preset_idx) else {
            return;
        };
        if clip.len() < 2 {
            return;
        }

        let target_idx = if let Some(free_idx) = self.voices.iter().position(|slot| !slot.active) {
            free_idx
        } else {
            let mut victim_idx = None;
            let mut oldest_age = u64::MAX;
            for (idx, slot) in self.voices.iter().enumerate() {
                if slot.priority <= req.priority && slot.age < oldest_age {
                    oldest_age = slot.age;
                    victim_idx = Some(idx);
                }
            }
            let Some(idx) = victim_idx else {
                return;
            };
            idx
        };

        self.next_age += 1;
        self.voices[target_idx] = VoiceSlot {
            active: true,
            preset_idx: req.preset_idx,
            bus: req.bus,
            priority: req.priority,
            gain: req.gain.max(0.0),
            frame_pos: 0,
            age: self.next_age,
        };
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
            self.deferred_reclaim[0] = Some(returned);
            self.has_deferred = true;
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
fn fill_gain_envelope(out: &mut [f32], current: &mut f32, target: f32, alpha: f32) {
    if (target - *current).abs() <= 1e-6 {
        *current = target;
        out.fill(target);
        return;
    }
    let mut g = *current;
    for slot in out {
        g += (target - g) * alpha;
        *slot = g;
    }
    if (target - g).abs() <= 1e-6 {
        g = target;
    }
    *current = g;
}
