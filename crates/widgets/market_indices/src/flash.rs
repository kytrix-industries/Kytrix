use ahash::AHashMap;
use smol_str::SmolStr;

use crate::model::{MarketIndexDirection, MarketIndexTopic};

pub const INDEX_FLASH_DURATION_S: f64 = 1.2;
pub const INDEX_FLASH_PEAK_OPACITY: f32 = 0.28;
const MAX_TRACKED_FLASHES: usize = 256;
const MAX_BURST_TRIGGERS: usize = 24;
const BURST_WINDOW_S: f64 = 0.016;
const TOPIC_COOLDOWN_S: f64 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IndexSlotFlashAction {
    TriggerFresh {
        direction: MarketIndexDirection,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        direction: MarketIndexDirection,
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
    direction: MarketIndexDirection,
    trigger_seq: u64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        if !(self.duration_s.is_finite()
            && self.duration_s > 0.0
            && now_s.is_finite()
            && self.start_s.is_finite()
            && self.active_until_s.is_finite()
            && now_s < self.active_until_s)
        {
            return 0.0;
        }
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = (elapsed / self.duration_s).clamp(0.0, 1.0) as f32;
        let remain = 1.0 - t;
        self.peak_opacity * remain * remain * remain
    }
}

#[derive(Default)]
pub struct IndexFlashTracker {
    gates: AHashMap<SmolStr, FlashGate>,
    seq: u64,
    last_reconciled_seq: u64,
    triggers_total: u64,
    burst_window_start_s: f64,
    burst_count: usize,
}

impl IndexFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.gates.clear();
        self.burst_count = 0;
    }

    pub fn trigger(
        &mut self,
        topic: &MarketIndexTopic,
        direction: MarketIndexDirection,
        now_s: f64,
        reduce_motion: bool,
    ) {
        if reduce_motion || !now_s.is_finite() || direction == MarketIndexDirection::Flat {
            if reduce_motion {
                self.gates.clear();
            }
            return;
        }

        if (now_s - self.burst_window_start_s).abs() > BURST_WINDOW_S {
            self.burst_window_start_s = now_s;
            self.burst_count = 0;
        }

        if let Some(existing) = self.gates.get(topic.code())
            && now_s - existing.start_s < TOPIC_COOLDOWN_S
        {
            return;
        }

        self.burst_count += 1;
        let peak_opacity = if self.burst_count > MAX_BURST_TRIGGERS {
            INDEX_FLASH_PEAK_OPACITY * 0.45
        } else {
            INDEX_FLASH_PEAK_OPACITY
        };

        self.seq = self.seq.wrapping_add(1);
        self.triggers_total = self.triggers_total.wrapping_add(1);
        self.gates.insert(
            topic.as_smol_str().clone(),
            FlashGate {
                start_s: now_s,
                duration_s: INDEX_FLASH_DURATION_S,
                active_until_s: now_s + INDEX_FLASH_DURATION_S,
                peak_opacity,
                direction,
                trigger_seq: self.seq,
            },
        );
        if self.gates.len() > MAX_TRACKED_FLASHES {
            self.prune(now_s);
        }
    }

    pub fn intensity(&self, code: &str, now_s: f64, reduce_motion: bool) -> f32 {
        if reduce_motion || !now_s.is_finite() {
            return 0.0;
        }
        self.gates
            .get(code)
            .map_or(0.0, |gate| gate.opacity_at(now_s))
    }

    pub fn has_active(&self, now_s: f64, reduce_motion: bool) -> bool {
        if reduce_motion || !now_s.is_finite() {
            return false;
        }
        self.gates.values().any(|gate| now_s < gate.active_until_s)
    }

    pub fn prune(&mut self, now_s: f64) {
        self.gates.retain(|_, gate| now_s < gate.active_until_s);
    }

    pub fn triggers_total(&self) -> u64 {
        self.triggers_total
    }

    pub fn reconcile_slots(
        &mut self,
        visible_codes: &[Option<&str>],
        prev_slot_codes: &[Option<SmolStr>],
        now_s: f64,
        reduce_motion: bool,
        out_actions: &mut Vec<IndexSlotFlashAction>,
    ) {
        out_actions.clear();

        if reduce_motion {
            self.gates.clear();
            self.last_reconciled_seq = self.seq;
            out_actions.resize(visible_codes.len(), IndexSlotFlashAction::EnsureOff);
            return;
        }

        let prev_reconciled = self.last_reconciled_seq;

        for (slot_idx, maybe_code) in visible_codes.iter().enumerate() {
            let Some(code) = *maybe_code else {
                out_actions.push(IndexSlotFlashAction::EnsureOff);
                continue;
            };
            let same_slot = prev_slot_codes
                .get(slot_idx)
                .and_then(|opt| opt.as_deref())
                .is_some_and(|prev| prev == code);
            match self.gates.get(code).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq > prev_reconciled {
                        out_actions.push(IndexSlotFlashAction::TriggerFresh {
                            direction: gate.direction,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(IndexSlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(IndexSlotFlashAction::TransferRemaining {
                            direction: gate.direction,
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(IndexSlotFlashAction::EnsureOff),
            }
        }

        self.last_reconciled_seq = self.seq;
        self.prune(now_s);
    }
}
