use audio::catalog::preset_index;

use crate::{
    engine::{TransferDirection, TransferTier},
    sound::{
        CRYPTO_WALLETS_SOUND_CUES, CUE_WALLET_IN, CUE_WALLET_IN_WHALE, CUE_WALLET_OUT,
        CUE_WALLET_OUT_WHALE, NORMAL_SOUND_COOLDOWN_MS, WHALE_SOUND_COOLDOWN_MS,
        WalletSoundThrottle, WalletTone,
    },
};

#[test]
fn presets_exist_in_audio_catalog() {
    assert_eq!(CRYPTO_WALLETS_SOUND_CUES.len(), 4);
    for cue in CRYPTO_WALLETS_SOUND_CUES {
        assert!(
            preset_index(cue.default_preset).is_some(),
            "missing preset {}",
            cue.default_preset.as_str()
        );
    }
    assert_eq!(
        WalletTone::from_direction_and_tier(TransferDirection::Incoming, TransferTier::Normal)
            .cue_id(),
        CUE_WALLET_IN
    );
    assert_eq!(
        WalletTone::from_direction_and_tier(TransferDirection::Outgoing, TransferTier::Large)
            .cue_id(),
        CUE_WALLET_OUT
    );
    assert_eq!(
        WalletTone::from_direction_and_tier(TransferDirection::Incoming, TransferTier::Whale)
            .cue_id(),
        CUE_WALLET_IN_WHALE
    );
    assert_eq!(
        WalletTone::from_direction_and_tier(TransferDirection::Outgoing, TransferTier::Whale)
            .cue_id(),
        CUE_WALLET_OUT_WHALE
    );
}

#[test]
fn per_channel_cooldown_and_whale_preemption() {
    let mut throttle = WalletSoundThrottle::new();
    assert!(throttle.allows(1_000, WalletTone::InNormal));
    assert!(!throttle.allows(1_200, WalletTone::InNormal));
    assert!(throttle.allows(1_200, WalletTone::OutNormal));
    assert!(throttle.allows(1_250, WalletTone::InWhale));
    assert!(!throttle.allows(1_400, WalletTone::InWhale));
    assert!(throttle.allows(1_250 + WHALE_SOUND_COOLDOWN_MS, WalletTone::InWhale));
    assert!(throttle.allows(1_200 + NORMAL_SOUND_COOLDOWN_MS, WalletTone::OutNormal));
}
