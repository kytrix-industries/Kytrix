use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{WalletAssetKind, WalletChain, WalletTxKind};

use crate::{
    alerts::{TOAST_BATCH_WINDOW_MS, WalletAlertEngine},
    config::CryptoWalletsConfig,
    engine::{TransferDirection, TransferMeta, TransferTier},
    sound::{CUE_WALLET_IN, CUE_WALLET_OUT_WHALE},
};

fn meta(id: u64, dir: TransferDirection, usd_value: f64, tier: TransferTier) -> TransferMeta {
    TransferMeta {
        id,
        timestamp_ms: 1_700_000_000_000,
        usd_value,
        amount_f64: 100.0,
        from_addr: 0,
        to_addr: 1,
        token_id: 0,
        packed: TransferMeta::pack(
            WalletChain::Ethereum,
            dir,
            WalletAssetKind::Erc20,
            WalletTxKind::Transfer,
            3,
            tier,
            false,
            0,
        ),
    }
}

#[test]
fn alerts_default_silent_and_suppress_warm_replay() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut engine = WalletAlertEngine::new();
    let default_cfg = CryptoWalletsConfig::default();
    let m = meta(
        1,
        TransferDirection::Incoming,
        500_000.0,
        TransferTier::Whale,
    );
    let out = engine.evaluate_transfer(&default_cfg, &m, "USDC", "500000", false, 1_000, &tr);
    assert!(out.sound_cue.is_none());
    assert!(out.toast.is_none());

    let active_cfg = CryptoWalletsConfig {
        sound_enabled: true,
        toast_enabled: true,
        ..CryptoWalletsConfig::default()
    };
    let suppressed = engine.evaluate_transfer(&active_cfg, &m, "USDC", "500000", true, 1_000, &tr);
    assert!(suppressed.sound_cue.is_none());
    assert!(suppressed.toast.is_none());
    assert!(!engine.has_pending_toasts());
}

#[test]
fn independent_thresholds_and_2s_toast_batching() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut engine = WalletAlertEngine::new();
    let cfg = CryptoWalletsConfig {
        sound_enabled: true,
        min_audio_usd: 10_000.0,
        toast_enabled: true,
        min_toast_usd: 100_000.0,
        ..CryptoWalletsConfig::default()
    };

    let m_audio_only = meta(
        1,
        TransferDirection::Incoming,
        15_000.0,
        TransferTier::Normal,
    );
    let out1 = engine.evaluate_transfer(&cfg, &m_audio_only, "ETH", "5", false, 1_000, &tr);
    assert_eq!(out1.sound_cue, Some(CUE_WALLET_IN.as_str()));
    assert!(out1.toast.is_none());
    assert!(!engine.has_pending_toasts());

    let m_whale = meta(
        2,
        TransferDirection::Outgoing,
        300_000.0,
        TransferTier::Whale,
    );
    let out2 = engine.evaluate_transfer(&cfg, &m_whale, "USDC", "300000", false, 2_000, &tr);
    assert_eq!(out2.sound_cue, Some(CUE_WALLET_OUT_WHALE.as_str()));
    assert!(out2.toast.is_none());
    assert!(engine.has_pending_toasts());

    let m_large = meta(
        3,
        TransferDirection::Incoming,
        120_000.0,
        TransferTier::Large,
    );
    let out3 = engine.evaluate_transfer(&cfg, &m_large, "SOL", "800", false, 3_000, &tr);
    assert!(out3.toast.is_none());

    assert!(engine.flush_due_toast(3_999, &tr).is_none());
    let batch_toast = engine
        .flush_due_toast(2_000 + TOAST_BATCH_WINDOW_MS, &tr)
        .expect("batched toast");
    assert!(batch_toast.title.contains("2"));
    assert!(!engine.has_pending_toasts());
}
