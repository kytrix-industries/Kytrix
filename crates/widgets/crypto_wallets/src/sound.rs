use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use widget::descriptor::SoundCueDescriptor;

use crate::engine::{TransferDirection, TransferTier};

pub const NORMAL_SOUND_COOLDOWN_MS: i64 = 600;
pub const WHALE_SOUND_COOLDOWN_MS: i64 = 300;

pub const CUE_WALLET_IN: SoundCueId = SoundCueId::new("wallet_in");
pub const CUE_WALLET_OUT: SoundCueId = SoundCueId::new("wallet_out");
pub const CUE_WALLET_IN_WHALE: SoundCueId = SoundCueId::new("wallet_in_whale");
pub const CUE_WALLET_OUT_WHALE: SoundCueId = SoundCueId::new("wallet_out_whale");

pub const PRESET_WIRE_PING: SoundPresetId = SoundPresetId::new("wire_ping");
pub const PRESET_DESK_CHAT: SoundPresetId = SoundPresetId::new("desk_chat");
pub const PRESET_WIRE_FLASH: SoundPresetId = SoundPresetId::new("wire_flash");
pub const PRESET_VAULT_SEAL: SoundPresetId = SoundPresetId::new("vault_seal");

pub const CRYPTO_WALLETS_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: CUE_WALLET_IN,
        label_key: "audio.cue.wallet_in",
        default_preset: PRESET_WIRE_PING,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_WALLET_OUT,
        label_key: "audio.cue.wallet_out",
        default_preset: PRESET_DESK_CHAT,
        priority: AudioPriority::Normal,
    },
    SoundCueDescriptor {
        cue_id: CUE_WALLET_IN_WHALE,
        label_key: "audio.cue.wallet_in_whale",
        default_preset: PRESET_WIRE_FLASH,
        priority: AudioPriority::High,
    },
    SoundCueDescriptor {
        cue_id: CUE_WALLET_OUT_WHALE,
        label_key: "audio.cue.wallet_out_whale",
        default_preset: PRESET_VAULT_SEAL,
        priority: AudioPriority::High,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WalletTone {
    InNormal,
    OutNormal,
    InWhale,
    OutWhale,
}

impl WalletTone {
    pub const fn from_direction_and_tier(dir: TransferDirection, tier: TransferTier) -> Self {
        let is_whale = matches!(tier, TransferTier::Whale);
        match (dir, is_whale) {
            (TransferDirection::Outgoing, true) => Self::OutWhale,
            (TransferDirection::Outgoing, false) => Self::OutNormal,
            (_, true) => Self::InWhale,
            (_, false) => Self::InNormal,
        }
    }

    pub const fn is_whale(self) -> bool {
        matches!(self, Self::InWhale | Self::OutWhale)
    }

    pub const fn is_inflow(self) -> bool {
        matches!(self, Self::InNormal | Self::InWhale)
    }

    pub const fn cue_id(self) -> SoundCueId {
        match self {
            Self::InNormal => CUE_WALLET_IN,
            Self::OutNormal => CUE_WALLET_OUT,
            Self::InWhale => CUE_WALLET_IN_WHALE,
            Self::OutWhale => CUE_WALLET_OUT_WHALE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ChannelThrottle {
    last_ms: Option<i64>,
    last_was_whale: bool,
}

impl ChannelThrottle {
    fn allows(&mut self, now_ms: i64, is_whale: bool) -> bool {
        match self.last_ms {
            Some(prev) => {
                let elapsed = now_ms.saturating_sub(prev);
                let allowed = if is_whale {
                    !self.last_was_whale || elapsed >= WHALE_SOUND_COOLDOWN_MS
                } else {
                    elapsed >= NORMAL_SOUND_COOLDOWN_MS
                };
                if allowed {
                    self.last_ms = Some(now_ms);
                    self.last_was_whale = is_whale;
                }
                allowed
            }
            None => {
                self.last_ms = Some(now_ms);
                self.last_was_whale = is_whale;
                true
            }
        }
    }

    fn reset(&mut self) {
        self.last_ms = None;
        self.last_was_whale = false;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WalletSoundThrottle {
    inflow: ChannelThrottle,
    outflow: ChannelThrottle,
}

impl WalletSoundThrottle {
    pub const fn new() -> Self {
        Self {
            inflow: ChannelThrottle {
                last_ms: None,
                last_was_whale: false,
            },
            outflow: ChannelThrottle {
                last_ms: None,
                last_was_whale: false,
            },
        }
    }

    pub fn allows(&mut self, now_ms: i64, tone: WalletTone) -> bool {
        if tone.is_inflow() {
            self.inflow.allows(now_ms, tone.is_whale())
        } else {
            self.outflow.allows(now_ms, tone.is_whale())
        }
    }

    pub fn reset(&mut self) {
        self.inflow.reset();
        self.outflow.reset();
    }
}
