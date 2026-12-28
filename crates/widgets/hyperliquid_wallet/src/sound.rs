use audio::{
    hub::AudioHub,
    types::{AudioPriority, SoundCueId, SoundPresetId},
};
use widget::descriptor::SoundCueDescriptor;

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
pub enum WalletSoundKind {
    LargeFill,
    Liquidation,
    LargeTransfer,
}

impl WalletSoundKind {
    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::LargeFill => CUE_WALLET_LARGE_FILL,
            Self::Liquidation => CUE_WALLET_LIQUIDATION,
            Self::LargeTransfer => CUE_WALLET_LARGE_TRANSFER,
        }
    }

    pub const fn is_critical(self) -> bool {
        matches!(self, Self::Liquidation)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WalletSoundThrottle {
    last_played_ms: Option<i64>,
    last_was_critical: bool,
}

impl WalletSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_played_ms: None,
            last_was_critical: false,
        }
    }

    pub fn allows(&mut self, now_ms: i64, kind: WalletSoundKind) -> bool {
        let is_critical = kind.is_critical();
        let allowed = match self.last_played_ms {
            None => true,
            Some(prev) => {
                let elapsed = now_ms.saturating_sub(prev);
                if elapsed >= WALLET_SOUND_COOLDOWN_MS {
                    true
                } else {
                    is_critical && !self.last_was_critical
                }
            }
        };
        if allowed {
            self.last_played_ms = Some(now_ms);
            self.last_was_critical = is_critical;
        }
        allowed
    }

    pub fn reset(&mut self) {
        self.last_played_ms = None;
        self.last_was_critical = false;
    }
}

pub fn play_wallet_sound(
    audio: Option<&AudioHub>,
    throttle: &mut WalletSoundThrottle,
    now_ms: i64,
    kind: WalletSoundKind,
    enabled: bool,
) -> bool {
    if !enabled {
        return false;
    }
    let Some(hub) = audio else {
        return false;
    };
    if !throttle.allows(now_ms, kind) {
        return false;
    }
    hub.play_cue(kind.cue_id().as_str())
}
