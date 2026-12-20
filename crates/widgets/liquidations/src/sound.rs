use std::time::{Duration, Instant};

use ahash::{AHashMap, AHashSet};
use audio::{
    catalog::{PRESET_LIQ_LONG, PRESET_LIQ_LONG_WHALE, PRESET_LIQ_SHORT, PRESET_LIQ_SHORT_WHALE},
    types::{AudioBus, AudioPriority, SoundCueId},
};
use data_core::decimal::Decimal;
use market_model::{
    instrument::{ListingKey, QuantityKind},
    market::{ForceOrder, PositionSide},
    venue::VenueMask,
};
use smol_str::SmolStr;
use widget::descriptor::SoundCueDescriptor;

use crate::engine::{LiquidationTier, is_valid_liquidation, normalize_quantities};

pub const NORMAL_SOUND_THROTTLE: Duration = Duration::from_millis(600);
pub const WHALE_SOUND_THROTTLE: Duration = Duration::from_millis(300);

pub const CUE_SHORT_LIQ: SoundCueId = SoundCueId::new("audio.cue.liq_short");
pub const CUE_LONG_LIQ: SoundCueId = SoundCueId::new("audio.cue.liq_long");
pub const CUE_SHORT_WHALE: SoundCueId = SoundCueId::new("audio.cue.liq_short_whale");
pub const CUE_LONG_WHALE: SoundCueId = SoundCueId::new("audio.cue.liq_long_whale");

pub const LIQUIDATIONS_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_SHORT_LIQ,
        label_key: "audio.cue.liq_short",
        default_preset: PRESET_LIQ_SHORT,
        bus: AudioBus::Alerts,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_LONG_LIQ,
        label_key: "audio.cue.liq_long",
        default_preset: PRESET_LIQ_LONG,
        bus: AudioBus::Alerts,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_SHORT_WHALE,
        label_key: "audio.cue.liq_short_whale",
        default_preset: PRESET_LIQ_SHORT_WHALE,
        bus: AudioBus::Alerts,
        priority: AudioPriority::Critical,
    },
    SoundCueDescriptor {
        cue_id: CUE_LONG_WHALE,
        label_key: "audio.cue.liq_long_whale",
        default_preset: PRESET_LIQ_LONG_WHALE,
        bus: AudioBus::Alerts,
        priority: AudioPriority::Critical,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AlertToneKind {
    ShortLiquidated,
    LongLiquidated,
    ShortWhale,
    LongWhale,
}

impl AlertToneKind {
    pub const fn from_order(side: PositionSide, tier: LiquidationTier) -> Self {
        Self::from_side_whale(side, matches!(tier, LiquidationTier::Whale))
    }

    pub const fn from_side_whale(side: PositionSide, is_whale: bool) -> Self {
        match (side, is_whale) {
            (PositionSide::Short, true) => Self::ShortWhale,
            (PositionSide::Short, false) => Self::ShortLiquidated,
            (PositionSide::Long, true) => Self::LongWhale,
            (PositionSide::Long, false) => Self::LongLiquidated,
        }
    }

    pub const fn is_whale(self) -> bool {
        matches!(self, Self::ShortWhale | Self::LongWhale)
    }

    pub const fn is_short_liq(self) -> bool {
        matches!(self, Self::ShortLiquidated | Self::ShortWhale)
    }

    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::ShortLiquidated => CUE_SHORT_LIQ,
            Self::LongLiquidated => CUE_LONG_LIQ,
            Self::ShortWhale => CUE_SHORT_WHALE,
            Self::LongWhale => CUE_LONG_WHALE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingAudioMeta {
    pub quantity_kind: QuantityKind,
    pub contract_size: Decimal,
    pub is_inverse: bool,
    pub base_symbol: SmolStr,
}

#[derive(Clone, Debug)]
pub struct LiquidationAudioFilter {
    pub audio_enabled: bool,
    pub min_notional_usd: f64,
    pub audio_min_notional_usd: f64,
    pub side_filter: Option<PositionSide>,
    pub venue_mask: VenueMask,
    pub selected_symbols: AHashSet<SmolStr>,
    pub listing_meta: AHashMap<ListingKey, ListingAudioMeta>,
}

impl Default for LiquidationAudioFilter {
    fn default() -> Self {
        Self {
            audio_enabled: false,
            min_notional_usd: 0.0,
            audio_min_notional_usd: 0.0,
            side_filter: None,
            venue_mask: VenueMask::ALL,
            selected_symbols: AHashSet::new(),
            listing_meta: AHashMap::new(),
        }
    }
}

impl LiquidationAudioFilter {
    pub fn matches_notional(&self, order: &ForceOrder) -> Option<f64> {
        if !self.audio_enabled || !is_valid_liquidation(order) {
            return None;
        }
        if let Some(side) = self.side_filter
            && order.position_side != side
        {
            return None;
        }
        if !self.venue_mask.contains(order.listing.route.venue) {
            return None;
        }
        let meta = self.listing_meta.get(&order.listing)?;
        if !self.selected_symbols.is_empty() && !self.selected_symbols.contains(&meta.base_symbol) {
            return None;
        }
        let (_, notional, notional_f64) = normalize_quantities(
            order.price,
            order.quantity,
            meta.quantity_kind,
            Some(meta.contract_size),
            meta.is_inverse,
        );
        if notional <= Decimal::ZERO
            || !notional_f64.is_finite()
            || notional_f64 < self.min_notional_usd
            || notional_f64 < self.audio_min_notional_usd
        {
            return None;
        }
        Some(notional_f64)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SideThrottle {
    last_time: Option<Instant>,
    last_was_whale: bool,
}

impl SideThrottle {
    fn allows(&mut self, now: Instant, is_whale: bool) -> bool {
        match self.last_time {
            Some(prev) => {
                let elapsed = now.saturating_duration_since(prev);
                let allowed = if is_whale {
                    !self.last_was_whale || elapsed >= WHALE_SOUND_THROTTLE
                } else {
                    elapsed >= NORMAL_SOUND_THROTTLE
                };
                if allowed {
                    self.last_time = Some(now);
                    self.last_was_whale = is_whale;
                }
                allowed
            }
            None => {
                self.last_time = Some(now);
                self.last_was_whale = is_whale;
                true
            }
        }
    }

    fn reset(&mut self) {
        self.last_time = None;
        self.last_was_whale = false;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CascadeSoundThrottle {
    short_side: SideThrottle,
    long_side: SideThrottle,
}

impl CascadeSoundThrottle {
    pub const fn new() -> Self {
        Self {
            short_side: SideThrottle {
                last_time: None,
                last_was_whale: false,
            },
            long_side: SideThrottle {
                last_time: None,
                last_was_whale: false,
            },
        }
    }

    pub fn allows(&mut self, now: Instant, tone: AlertToneKind) -> bool {
        if tone.is_short_liq() {
            self.short_side.allows(now, tone.is_whale())
        } else {
            self.long_side.allows(now, tone.is_whale())
        }
    }

    pub fn reset(&mut self) {
        self.short_side.reset();
        self.long_side.reset();
    }
}
