use ahash::AHashMap;
use smol_str::SmolStr;

use crate::engine::BeatOutcome;

pub const CALENDAR_FLASH_DURATION_S: f64 = 1.8;
pub const CALENDAR_FLASH_PEAK_OPACITY: f32 = 0.32;
const MAX_TRACKED_FLASHES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveCalendarFlash {
    pub outcome: BeatOutcome,
    pub opacity: f32,
    pub remaining_s: f64,
    pub trigger_seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CalendarSlotFlashAction {
    TriggerFresh {
        outcome: BeatOutcome,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        outcome: BeatOutcome,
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
    outcome: BeatOutcome,
    trigger_seq: u64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        if self.duration_s <= 0.0 || now_s >= self.active_until_s {
            return 0.0;
        }
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = (elapsed / self.duration_s).clamp(0.0, 1.0) as f32;
        let remain = 1.0 - t;
        self.peak_opacity * remain * remain * remain
    }
}

#[derive(Default)]
pub struct CalendarFlashTracker {
    gates: AHashMap<SmolStr, FlashGate>,
    seq: u64,
    last_reconciled_seq: u64,
    triggers_total: u64,
}

impl CalendarFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.gates.clear();
    }

    pub fn trigger(
        &mut self,
        event_id: SmolStr,
        outcome: BeatOutcome,
        now_s: f64,
        reduce_motion: bool,
    ) {
        if reduce_motion || !now_s.is_finite() {
            if reduce_motion {
                self.gates.clear();
            }
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        self.triggers_total = self.triggers_total.wrapping_add(1);
        self.gates.insert(
            event_id,
            FlashGate {
                start_s: now_s,
                duration_s: CALENDAR_FLASH_DURATION_S,
                active_until_s: now_s + CALENDAR_FLASH_DURATION_S,
                peak_opacity: CALENDAR_FLASH_PEAK_OPACITY,
                outcome,
                trigger_seq: self.seq,
            },
        );
        if self.gates.len() > MAX_TRACKED_FLASHES {
            self.prune(now_s);
        }
    }

    pub fn intensity(&self, event_id: &str, now_s: f64, reduce_motion: bool) -> f32 {
        if reduce_motion || !now_s.is_finite() {
            return 0.0;
        }
        self.gates
            .get(event_id)
            .map_or(0.0, |gate| gate.opacity_at(now_s))
    }

    pub fn outcome(&self, event_id: &str, now_s: f64, reduce_motion: bool) -> Option<BeatOutcome> {
        if reduce_motion || !now_s.is_finite() {
            return None;
        }
        self.gates
            .get(event_id)
            .filter(|gate| now_s < gate.active_until_s)
            .map(|gate| gate.outcome)
    }

    pub fn active_gate(
        &self,
        event_id: &str,
        now_s: f64,
        reduce_motion: bool,
    ) -> Option<ActiveCalendarFlash> {
        if reduce_motion || !now_s.is_finite() {
            return None;
        }
        let gate = self.gates.get(event_id).copied()?;
        if now_s >= gate.active_until_s {
            return None;
        }
        Some(ActiveCalendarFlash {
            outcome: gate.outcome,
            opacity: gate.opacity_at(now_s),
            remaining_s: (gate.active_until_s - now_s).max(0.0),
            trigger_seq: gate.trigger_seq,
        })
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

    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    pub fn active_count(&self, now_s: f64) -> usize {
        self.gates
            .values()
            .filter(|gate| now_s < gate.active_until_s)
            .count()
    }

    pub fn reconcile_slots<S: AsRef<str>>(
        &mut self,
        visible_event_ids: &[Option<S>],
        prev_slot_ids: &[Option<SmolStr>],
        now_s: f64,
        reduce_motion: bool,
        out_actions: &mut Vec<CalendarSlotFlashAction>,
    ) {
        out_actions.clear();

        if reduce_motion {
            self.gates.clear();
            self.last_reconciled_seq = self.seq;
            out_actions.resize(visible_event_ids.len(), CalendarSlotFlashAction::EnsureOff);
            return;
        }

        let prev_reconciled = self.last_reconciled_seq;

        for (slot_idx, maybe_id) in visible_event_ids.iter().enumerate() {
            let Some(event_id) = maybe_id.as_ref().map(AsRef::as_ref) else {
                out_actions.push(CalendarSlotFlashAction::EnsureOff);
                continue;
            };
            let same_slot = prev_slot_ids
                .get(slot_idx)
                .and_then(|opt| opt.as_deref())
                .is_some_and(|prev| prev == event_id);
            match self.gates.get(event_id).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq > prev_reconciled {
                        out_actions.push(CalendarSlotFlashAction::TriggerFresh {
                            outcome: gate.outcome,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(CalendarSlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(CalendarSlotFlashAction::TransferRemaining {
                            outcome: gate.outcome,
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(CalendarSlotFlashAction::EnsureOff),
            }
        }

        self.last_reconciled_seq = self.seq;
        self.prune(now_s);
    }
}
