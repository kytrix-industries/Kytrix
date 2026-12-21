use std::time::{Duration, Instant};

use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use widget::descriptor::SoundCueDescriptor;

pub const WALLET_SOUND_COOLDOWN: Duration = Duration::from_millis(800);
pub const WALLET_SOUND_COOLDOWN_MS: i64 = 800;

pub const CUE_WALLET_LARGE_FILL: SoundCueId = SoundCueId::new("hyperliquid_wallet.large_fill");
pub const CUE_WALLET_LIQUIDATION: SoundCueId = SoundCueId::new("hyperliquid_wallet.liquidation");
pub const CUE_WALLET_LARGE_TRANSFER: SoundCueId =
    SoundCueId::new("hyperliquid_wallet.large_transfer");

pub const PRESET_FILL_STAMP: SoundPresetId = SoundPresetId::new("fill_stamp");
pub const PRESET_CRITICAL_GUARD: SoundPresetId = SoundPresetId::new("critical_guard");
pub const PRESET_CLEARING_GONG: SoundPresetId = SoundPresetId::new("clearing_gong");

pub const HYPERLIQUID_WALLET_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_WALLET_LARGE_FILL,
        label_key: "audio.cue.hyperliquid_wallet_large_fill",
        default_preset: PRESET_FILL_STAMP,
        priority: AudioPriority::High,
    },
    SoundCueDescriptor {
        cue_id: CUE_WALLET_LIQUIDATION,
        label_key: "audio.cue.hyperliquid_wallet_liquidation",
        default_preset: PRESET_CRITICAL_GUARD,
        priority: AudioPriority::Critical,
    },
    SoundCueDescriptor {
        cue_id: CUE_WALLET_LARGE_TRANSFER,
        label_key: "audio.cue.hyperliquid_wallet_large_transfer",
        default_preset: PRESET_CLEARING_GONG,
        priority: AudioPriority::Normal,
    },
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum WalletTone {
    LargeFill,
    Liquidation,
    LargeTransfer,
}

impl WalletTone {
    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::LargeFill => CUE_WALLET_LARGE_FILL,
            Self::Liquidation => CUE_WALLET_LIQUIDATION,
            Self::LargeTransfer => CUE_WALLET_LARGE_TRANSFER,
        }
    }

    pub const fn priority(self) -> AudioPriority {
        match self {
            Self::LargeFill => AudioPriority::High,
            Self::Liquidation => AudioPriority::Critical,
            Self::LargeTransfer => AudioPriority::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WalletSoundThrottle {
    last_instant: Option<Instant>,
    last_ms: Option<i64>,
}

impl WalletSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_instant: None,
            last_ms: None,
        }
    }

    pub fn allows(&mut self, now: Instant) -> bool {
        match self.last_instant {
            Some(prev) if now.saturating_duration_since(prev) < WALLET_SOUND_COOLDOWN => false,
            _ => {
                self.last_instant = Some(now);
                true
            }
        }
    }

    pub fn allows_ms(&mut self, now_ms: i64) -> bool {
        match self.last_ms {
            Some(prev) if now_ms.saturating_sub(prev) < WALLET_SOUND_COOLDOWN_MS => false,
            _ => {
                self.last_ms = Some(now_ms);
                true
            }
        }
    }

    pub fn reset(&mut self) {
        self.last_instant = None;
        self.last_ms = None;
    }
}
