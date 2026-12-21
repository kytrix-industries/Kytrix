use std::time::{Duration, Instant};

use audio::{catalog::preset_index, types::AudioPriority};

use super::sound::{
    CUE_WALLET_LARGE_FILL, CUE_WALLET_LARGE_TRANSFER, CUE_WALLET_LIQUIDATION,
    HYPERLIQUID_WALLET_SOUND_CUES, PRESET_CLEARING_GONG, PRESET_CRITICAL_GUARD, PRESET_FILL_STAMP,
    WalletSoundThrottle, WalletTone,
};

#[test]
fn wallet_tones_map_to_expected_cues_and_priorities() {
    assert_eq!(WalletTone::LargeFill.cue_id(), CUE_WALLET_LARGE_FILL);
    assert_eq!(WalletTone::Liquidation.cue_id(), CUE_WALLET_LIQUIDATION);
    assert_eq!(
        WalletTone::LargeTransfer.cue_id(),
        CUE_WALLET_LARGE_TRANSFER
    );

    assert_eq!(WalletTone::LargeFill.priority(), AudioPriority::High);
    assert_eq!(WalletTone::Liquidation.priority(), AudioPriority::Critical);
    assert_eq!(WalletTone::LargeTransfer.priority(), AudioPriority::Normal);
}

#[test]
fn sound_cues_descriptor_table_matches_contract() {
    assert_eq!(HYPERLIQUID_WALLET_SOUND_CUES.len(), 3);

    let fill = HYPERLIQUID_WALLET_SOUND_CUES[0];
    assert_eq!(fill.cue_id, CUE_WALLET_LARGE_FILL);
    assert_eq!(fill.label_key, "audio.cue.hyperliquid_wallet_large_fill");
    assert_eq!(fill.default_preset, PRESET_FILL_STAMP);
    assert!(preset_index(fill.default_preset).is_some());
    assert_eq!(fill.priority, AudioPriority::High);

    let liq = HYPERLIQUID_WALLET_SOUND_CUES[1];
    assert_eq!(liq.cue_id, CUE_WALLET_LIQUIDATION);
    assert_eq!(liq.label_key, "audio.cue.hyperliquid_wallet_liquidation");
    assert_eq!(liq.default_preset, PRESET_CRITICAL_GUARD);
    assert!(preset_index(liq.default_preset).is_some());
    assert_eq!(liq.priority, AudioPriority::Critical);

    let transfer = HYPERLIQUID_WALLET_SOUND_CUES[2];
    assert_eq!(transfer.cue_id, CUE_WALLET_LARGE_TRANSFER);
    assert_eq!(
        transfer.label_key,
        "audio.cue.hyperliquid_wallet_large_transfer"
    );
    assert_eq!(transfer.default_preset, PRESET_CLEARING_GONG);
    assert!(preset_index(transfer.default_preset).is_some());
    assert_eq!(transfer.priority, AudioPriority::Normal);
}

#[test]
fn throttle_enforces_800ms_cooldown() {
    let mut throttle = WalletSoundThrottle::new();
    let t0 = Instant::now();
    assert!(throttle.allows(t0));
    assert!(!throttle.allows(t0 + Duration::from_millis(799)));
    assert!(throttle.allows(t0 + Duration::from_millis(800)));

    throttle.reset();
    assert!(throttle.allows_ms(10_000));
    assert!(!throttle.allows_ms(10_799));
    assert!(throttle.allows_ms(10_800));
}
