use ahash::AHashMap;
use ui::{
    app::Window,
    color::Color,
    controls::row_flash::{RowFlashHandle, RowFlashSpec},
    math::clamp_f64,
    theme::{TerminalPalette, Theme},
};

use crate::model::RowKey;

pub const TICK_FLASH_DURATION_S: f64 = 0.40;
pub const TICK_FLASH_PEAK_OPACITY: f32 = 0.22;
const MAX_TRACKED_FLASHES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickFlashDirection {
    Up,
    Down,
}

impl TickFlashDirection {
    pub const fn color(self, palette: &TerminalPalette) -> Color {
        match self {
            Self::Up => palette.market_up,
            Self::Down => palette.market_down,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotFlashAction {
    TriggerFresh {
        direction: TickFlashDirection,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        direction: TickFlashDirection,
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
    direction: TickFlashDirection,
    trigger_seq: u64,
}

impl FlashGate {
    fn opacity_at(self, now_s: f64) -> f32 {
        if !(self.duration_s.is_finite() && self.duration_s > 0.0) || now_s >= self.active_until_s {
            return 0.0;
        }
        let elapsed = (now_s - self.start_s).max(0.0);
        let t = clamp_f64(elapsed / self.duration_s, 0.0, 1.0) as f32;
        let remain = 1.0 - t;
        self.peak_opacity * remain * remain
    }
}

#[derive(Default)]
pub struct TickFlashTracker {
    gates: AHashMap<RowKey, FlashGate>,
    seq: u64,
    last_reconciled_seq: u64,
    triggers_total: u64,
}

impl TickFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.gates.clear();
    }

    pub fn trigger(&mut self, key: RowKey, positive: bool, now_s: f64, reduce_motion: bool) -> u64 {
        if reduce_motion || !now_s.is_finite() {
            if reduce_motion {
                self.gates.clear();
            }
            return self.seq;
        }
        self.seq = self.seq.wrapping_add(1);
        self.triggers_total = self.triggers_total.wrapping_add(1);
        let direction = if positive {
            TickFlashDirection::Up
        } else {
            TickFlashDirection::Down
        };
        self.gates.insert(
            key,
            FlashGate {
                start_s: now_s,
                duration_s: TICK_FLASH_DURATION_S,
                active_until_s: now_s + TICK_FLASH_DURATION_S,
                peak_opacity: TICK_FLASH_PEAK_OPACITY,
                direction,
                trigger_seq: self.seq,
            },
        );
        if self.gates.len() > MAX_TRACKED_FLASHES {
            self.prune(now_s);
        }
        self.seq
    }

    pub fn intensity(&self, key: RowKey, now_s: f64, reduce_motion: bool) -> f32 {
        if reduce_motion || !now_s.is_finite() {
            return 0.0;
        }
        self.gates
            .get(&key)
            .map_or(0.0, |gate| gate.opacity_at(now_s))
    }

    pub fn direction(
        &self,
        key: RowKey,
        now_s: f64,
        reduce_motion: bool,
    ) -> Option<TickFlashDirection> {
        if reduce_motion || !now_s.is_finite() {
            return None;
        }
        self.gates
            .get(&key)
            .filter(|gate| now_s < gate.active_until_s)
            .map(|gate| gate.direction)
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

    pub fn current_seq(&self) -> u64 {
        self.seq
    }

    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    pub fn reconcile_slots(
        &mut self,
        visible_keys: &[Option<RowKey>],
        prev_slot_keys: &[Option<RowKey>],
        now_s: f64,
        reduce_motion: bool,
        out_actions: &mut Vec<SlotFlashAction>,
    ) {
        out_actions.clear();

        if reduce_motion {
            self.gates.clear();
            self.last_reconciled_seq = self.seq;
            out_actions.resize(visible_keys.len(), SlotFlashAction::EnsureOff);
            return;
        }

        let prev_reconciled = self.last_reconciled_seq;

        for (slot_idx, &maybe_key) in visible_keys.iter().enumerate() {
            let Some(key) = maybe_key else {
                out_actions.push(SlotFlashAction::EnsureOff);
                continue;
            };
            let same_slot = prev_slot_keys
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some_and(|prev| prev == key);
            match self.gates.get(&key).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq > prev_reconciled {
                        out_actions.push(SlotFlashAction::TriggerFresh {
                            direction: gate.direction,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(SlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(SlotFlashAction::TransferRemaining {
                            direction: gate.direction,
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(SlotFlashAction::EnsureOff),
            }
        }

        self.last_reconciled_seq = self.seq;
        self.prune(now_s);
    }
}

pub(crate) fn apply_row_flash_action(
    window: &mut Window,
    flash: &mut RowFlashHandle,
    theme: &Theme,
    action: SlotFlashAction,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            direction,
            peak_opacity,
            duration_s,
        } => {
            let color = direction.color(&theme.palette);
            flash.trigger(
                window,
                Some(color),
                RowFlashSpec {
                    peak_opacity,
                    rest_opacity: 0.0,
                    duration_s,
                },
            );
        }
        SlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let color = direction.color(&theme.palette);
            flash.trigger(
                window,
                Some(color),
                RowFlashSpec {
                    peak_opacity: from_opacity,
                    rest_opacity: 0.0,
                    duration_s: remaining_s.max(0.01),
                },
            );
        }
        SlotFlashAction::KeepRunning => {}
        SlotFlashAction::EnsureOff => {
            if window.node_motion(flash.node()).opacity.unwrap_or(0.0) > 0.001 {
                flash.reset(window, 0.0);
            }
        }
    }
}
