use ahash::AHashMap;

pub const NORMAL_FLASH_DURATION_S: f64 = 1.2;
pub const NORMAL_FLASH_PEAK_OPACITY: f32 = 0.16;
pub const PRIORITY_FLASH_DURATION_S: f64 = 1.8;
pub const PRIORITY_FLASH_PEAK_OPACITY: f32 = 0.28;
const MAX_TRACKED_FLASHES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FlashTier {
    Normal,
    Priority,
}

impl FlashTier {
    pub const fn peak_opacity(self) -> f32 {
        match self {
            Self::Normal => NORMAL_FLASH_PEAK_OPACITY,
            Self::Priority => PRIORITY_FLASH_PEAK_OPACITY,
        }
    }

    pub const fn duration_s(self) -> f64 {
        match self {
            Self::Normal => NORMAL_FLASH_DURATION_S,
            Self::Priority => PRIORITY_FLASH_DURATION_S,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum XFeedSlotFlashAction {
    TriggerFresh {
        tier: FlashTier,
        peak_opacity: f32,
        duration_s: f64,
    },
    KeepRunning,
    TransferRemaining {
        tier: FlashTier,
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
    tier: FlashTier,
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
pub struct XFeedFlashTracker {
    gates: AHashMap<u64, FlashGate>,
    seq: u64,
    last_reconciled_seq: u64,
    triggers_total: u64,
}

impl XFeedFlashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.gates.clear();
    }

    pub fn trigger(&mut self, tweet_id: u64, tier: FlashTier, now_s: f64, reduce_motion: bool) {
        if reduce_motion || !now_s.is_finite() {
            if reduce_motion {
                self.gates.clear();
            }
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        self.triggers_total = self.triggers_total.wrapping_add(1);
        let duration_s = tier.duration_s();
        self.gates.insert(
            tweet_id,
            FlashGate {
                start_s: now_s,
                duration_s,
                active_until_s: now_s + duration_s,
                peak_opacity: tier.peak_opacity(),
                tier,
                trigger_seq: self.seq,
            },
        );
        if self.gates.len() > MAX_TRACKED_FLASHES {
            self.prune(now_s);
        }
    }

    pub fn intensity(&self, tweet_id: u64, now_s: f64, reduce_motion: bool) -> f32 {
        if reduce_motion || !now_s.is_finite() {
            return 0.0;
        }
        self.gates
            .get(&tweet_id)
            .map_or(0.0, |gate| gate.opacity_at(now_s))
    }

    pub fn tier(&self, tweet_id: u64, now_s: f64, reduce_motion: bool) -> Option<FlashTier> {
        if reduce_motion || !now_s.is_finite() {
            return None;
        }
        self.gates
            .get(&tweet_id)
            .filter(|gate| now_s < gate.active_until_s)
            .map(|gate| gate.tier)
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

    pub fn active_count(&self, now_s: f64) -> usize {
        self.gates
            .values()
            .filter(|gate| now_s < gate.active_until_s)
            .count()
    }

    pub fn reconcile_slots(
        &mut self,
        visible_tweet_ids: &[Option<u64>],
        prev_slot_ids: &[Option<u64>],
        now_s: f64,
        reduce_motion: bool,
        out_actions: &mut Vec<XFeedSlotFlashAction>,
    ) {
        out_actions.clear();

        if reduce_motion {
            self.gates.clear();
            self.last_reconciled_seq = self.seq;
            out_actions.resize(visible_tweet_ids.len(), XFeedSlotFlashAction::EnsureOff);
            return;
        }

        let prev_reconciled = self.last_reconciled_seq;

        for (slot_idx, maybe_id) in visible_tweet_ids.iter().enumerate() {
            let Some(tweet_id) = *maybe_id else {
                out_actions.push(XFeedSlotFlashAction::EnsureOff);
                continue;
            };
            let same_slot = prev_slot_ids
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some_and(|prev| prev == tweet_id);
            match self.gates.get(&tweet_id).copied() {
                Some(gate) if now_s < gate.active_until_s => {
                    if gate.trigger_seq > prev_reconciled {
                        out_actions.push(XFeedSlotFlashAction::TriggerFresh {
                            tier: gate.tier,
                            peak_opacity: gate.peak_opacity,
                            duration_s: gate.duration_s,
                        });
                    } else if same_slot {
                        out_actions.push(XFeedSlotFlashAction::KeepRunning);
                    } else {
                        let remaining_s = (gate.active_until_s - now_s).max(0.0);
                        out_actions.push(XFeedSlotFlashAction::TransferRemaining {
                            tier: gate.tier,
                            from_opacity: gate.opacity_at(now_s),
                            remaining_s,
                        });
                    }
                }
                _ => out_actions.push(XFeedSlotFlashAction::EnsureOff),
            }
        }

        self.last_reconciled_seq = self.seq;
        self.prune(now_s);
    }
}
