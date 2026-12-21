use std::collections::VecDeque;

use ahash::AHashMap;
use ui::math::clamp_f64;

use crate::engine::{TransferDirection, TransferMeta, TransferTier};

pub const NORMAL_FLASH_PEAK_OPACITY: f32 = 0.24;
pub const LARGE_FLASH_PEAK_OPACITY: f32 = 0.36;
pub const WHALE_FLASH_PEAK_OPACITY: f32 = 0.48;
pub const NORMAL_FLASH_DURATION_S: f64 = 0.34;
pub const LARGE_FLASH_DURATION_S: f64 = 0.48;
pub const WHALE_FLASH_DURATION_S: f64 = 0.68;
pub const BURST_WINDOW_S: f64 = 0.50;
pub const BURST_SOFT_RATE_HZ: f64 = 20.0;
pub const BURST_HARD_RATE_HZ: f64 = 80.0;
pub const BURST_MIN_OPACITY_SCALE: f32 = 0.50;
pub const BURST_MIN_DURATION_SCALE: f64 = 0.62;
const MAX_RECENT_TRIGGERS: usize = 64;
const MAX_TRACKED_GATES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashTone {
    Positive,
    Negative,
    Neutral,
}

impl FlashTone {
    pub const fn from_direction(dir: TransferDirection) -> Self {
        match dir {
            TransferDirection::Incoming => Self::Positive,
            TransferDirection::Outgoing => Self::Negative,
            TransferDirection::SelfTransfer | TransferDirection::Observed => Self::Neutral,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlashCandidate {
    pub id: u64,
    pub tone: FlashTone,
    pub tier: TransferTier,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlashReconcileFlags {
    pub now_s: f64,
    pub allow_trigger: bool,
    pub reduce_motion: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotFlashAction {
    TriggerFresh {
        tone: FlashTone,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        tone: FlashTone,
        from_opacity: f32,
        remaining_s: f64,
    },
    EnsureOff,
}

#[derive(Clone, Copy, Debug)]
struct FlashGate {
    start_s: f64,
    duration_s: f64,
    active_until_s: f64,
    peak_opacity: f32,
    tone: FlashTone,
    trigger_seq: u64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        if !(self.duration_s.is_finite() && self.duration_s > 0.0) {
            return 0.0;
        }
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = clamp_f64(elapsed / self.duration_s, 0.0, 1.0) as f32;
        let remain = 1.0 - t;
        self.peak_opacity * remain * remain * remain
    }
}

#[derive(Default)]
pub struct WalletFlashTracker {
    gates: AHashMap<u64, FlashGate>,
    recent_triggers: VecDeque<f64>,
    triggers: u64,
    attenuated_triggers: u64,
    reconcile_seq: u64,
}

impl WalletFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.gates.clear();
        self.recent_triggers.clear();
    }

    pub fn has_active(&self, now_s: f64) -> bool {
        self.gates.values().any(|gate| now_s < gate.active_until_s)
    }

    pub fn clear_gates(&mut self) {
        self.gates.clear();
    }

    pub const fn triggers_total(&self) -> u64 {
        self.triggers
    }

    pub const fn attenuated_triggers_total(&self) -> u64 {
        self.attenuated_triggers
    }

    pub fn opacity_for(&self, id: u64, now_s: f64) -> f32 {
        self.gates
            .get(&id)
            .filter(|gate| now_s < gate.active_until_s)
            .map_or(0.0, |gate| gate.opacity_at(now_s))
    }

    fn burst_scales(&mut self, now_s: f64, tier: TransferTier) -> (f32, f64, bool) {
        let cutoff = now_s - BURST_WINDOW_S;
        while self.recent_triggers.front().is_some_and(|&t| t < cutoff) {
            self.recent_triggers.pop_front();
        }
        if tier == TransferTier::Whale {
            return (1.0, 1.0, false);
        }
        let rate_hz = self.recent_triggers.len() as f64 / BURST_WINDOW_S;
        if !(rate_hz.is_finite() && rate_hz > BURST_SOFT_RATE_HZ) {
            return (1.0, 1.0, false);
        }
        let t = clamp_f64(
            (rate_hz - BURST_SOFT_RATE_HZ) / (BURST_HARD_RATE_HZ - BURST_SOFT_RATE_HZ),
            0.0,
            1.0,
        );
        let op_scale = 1.0 + (BURST_MIN_OPACITY_SCALE - 1.0) * (t as f32);
        let dur_scale = 1.0 + (BURST_MIN_DURATION_SCALE - 1.0) * t;
        (op_scale, dur_scale, true)
    }

    fn record_trigger_time(&mut self, now_s: f64) {
        if self.recent_triggers.len() >= MAX_RECENT_TRIGGERS {
            self.recent_triggers.pop_front();
        }
        self.recent_triggers.push_back(now_s);
    }

    pub fn reconcile(
        &mut self,
        visible_rows: &[TransferMeta],
        prev_slot_ids: &[Option<u64>],
        candidates: &[FlashCandidate],
        flags: FlashReconcileFlags,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        let FlashReconcileFlags {
            now_s,
            allow_trigger,
            reduce_motion,
        } = flags;
        out_actions.clear();
        self.reconcile_seq = self.reconcile_seq.wrapping_add(1);
        let cur_seq = self.reconcile_seq;

        if reduce_motion {
            self.clear();
            out_actions.resize(visible_rows.len(), SlotFlashAction::EnsureOff);
            return;
        }

        if allow_trigger && !candidates.is_empty() {
            for cand in candidates {
                let (op_scale, dur_scale, attenuated) = self.burst_scales(now_s, cand.tier);
                let (base_peak, base_dur) = match cand.tier {
                    TransferTier::Normal => (NORMAL_FLASH_PEAK_OPACITY, NORMAL_FLASH_DURATION_S),
                    TransferTier::Large => (LARGE_FLASH_PEAK_OPACITY, LARGE_FLASH_DURATION_S),
                    TransferTier::Whale => (WHALE_FLASH_PEAK_OPACITY, WHALE_FLASH_DURATION_S),
                };
                let peak_opacity = base_peak * op_scale;
                let duration_s = base_dur * dur_scale;
                self.gates.insert(
                    cand.id,
                    FlashGate {
                        start_s: now_s,
                        duration_s,
                        active_until_s: now_s + duration_s,
                        peak_opacity,
                        tone: cand.tone,
                        trigger_seq: cur_seq,
                    },
                );
                self.record_trigger_time(now_s);
                self.triggers = self.triggers.wrapping_add(1);
                if attenuated {
                    self.attenuated_triggers = self.attenuated_triggers.wrapping_add(1);
                }
            }
        }

        for (slot_idx, row) in visible_rows.iter().enumerate() {
            let same_slot = prev_slot_ids
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some_and(|prev| prev == row.id);
            match self.gates.get(&row.id).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq == cur_seq {
                        out_actions.push(SlotFlashAction::TriggerFresh {
                            tone: gate.tone,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(SlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(SlotFlashAction::TransferRemaining {
                            tone: gate.tone,
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(SlotFlashAction::EnsureOff),
            }
        }

        if self.gates.len() > MAX_TRACKED_GATES {
            self.gates.retain(|_, gate| now_s < gate.active_until_s);
        }
    }
}
