use std::sync::Arc;

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, AudioPriority, CueRoute},
};
use platform_audio::api::NullAudioBackend;

use crate::sound::{
    CUE_WALLET_LARGE_FILL, CUE_WALLET_LARGE_TRANSFER, CUE_WALLET_LIQUIDATION,
    HYPERLIQUID_WALLET_SOUND_CUES, PRESET_CLEARING_GONG, PRESET_CRITICAL_GUARD, PRESET_FILL_STAMP,
    WALLET_SOUND_COOLDOWN_MS, WalletSoundKind, WalletSoundThrottle, play_wallet_sound,
};

#[test]
fn cue_descriptors_match_registry_contract() {
    assert_eq!(HYPERLIQUID_WALLET_SOUND_CUES.len(), 3);
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[0].cue_id,
        CUE_WALLET_LARGE_FILL
    );
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[0].default_preset,
        PRESET_FILL_STAMP
    );
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[0].priority,
        AudioPriority::High
    );

    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[1].cue_id,
        CUE_WALLET_LIQUIDATION
    );
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[1].default_preset,
        PRESET_CRITICAL_GUARD
    );
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[1].priority,
        AudioPriority::Critical
    );

    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[2].cue_id,
        CUE_WALLET_LARGE_TRANSFER
    );
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[2].default_preset,
        PRESET_CLEARING_GONG
    );
    assert_eq!(
        HYPERLIQUID_WALLET_SOUND_CUES[2].priority,
        AudioPriority::Normal
    );
}

#[test]
fn throttle_enforces_800ms_and_critical_preemption() {
    let mut throttle = WalletSoundThrottle::new();
    assert!(throttle.allows(1_000, WalletSoundKind::LargeFill));
    assert!(!throttle.allows(1_500, WalletSoundKind::LargeFill));
    assert!(!throttle.allows(1_799, WalletSoundKind::LargeTransfer));
    assert!(throttle.allows(1_799, WalletSoundKind::Liquidation));
    assert!(!throttle.allows(2_000, WalletSoundKind::Liquidation));
    assert!(throttle.allows(
        1_799 + WALLET_SOUND_COOLDOWN_MS,
        WalletSoundKind::LargeTransfer
    ));
    throttle.reset();
    assert!(throttle.allows(0, WalletSoundKind::LargeFill));
}

#[test]
fn play_wallet_sound_dispatches_to_audio_hub_when_enabled() {
    let routes: Vec<_> = HYPERLIQUID_WALLET_SOUND_CUES
        .iter()
        .map(|d| {
            (
                d.cue_id,
                CueRoute {
                    preset_idx: preset_index(d.default_preset).expect("valid preset"),
                    priority: d.priority,
                },
            )
        })
        .collect();
    let hub = AudioHub::new(
        Arc::new(NullAudioBackend),
        routes,
        AudioPolicyConfig::default(),
    )
    .expect("audio hub")
    .with_cue_recording();

    let mut throttle = WalletSoundThrottle::new();
    assert!(!play_wallet_sound(
        Some(&hub),
        &mut throttle,
        1_000,
        WalletSoundKind::LargeFill,
        false
    ));
    assert_eq!(hub.recorded_cues().len(), 0);

    assert!(play_wallet_sound(
        Some(&hub),
        &mut throttle,
        1_000,
        WalletSoundKind::LargeFill,
        true
    ));
    assert_eq!(hub.count_cue(CUE_WALLET_LARGE_FILL.as_str()), 1);

    assert!(!play_wallet_sound(
        Some(&hub),
        &mut throttle,
        1_200,
        WalletSoundKind::LargeTransfer,
        true
    ));
    assert!(play_wallet_sound(
        Some(&hub),
        &mut throttle,
        1_200,
        WalletSoundKind::Liquidation,
        true
    ));
    assert_eq!(hub.count_cue(CUE_WALLET_LIQUIDATION.as_str()), 1);
}
