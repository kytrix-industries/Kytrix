use data_core::{address::EvmAddress, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidTwapStatusKind},
    market::TradeSide,
};
use smol_str::SmolStr;
use ui::controls::feedback::ToastTone;

use crate::{
    address_book::{AddressBookDocument, WalletEntry, WalletStreamMode},
    alerts::{AlertRuleKind, WalletAlertEngine, resolve_alerts_enabled},
    config::AlertConfig,
    model::{ActivityCategory, ActivityEvent, RowKey},
    sound::WalletSoundKind,
};

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

fn translator() -> Translate {
    Translate::new(i18n_locales::catalog::embedded(), Locale::En)
}

fn sample_event(seq: u64, cat: ActivityCategory, notional: f64) -> ActivityEvent {
    ActivityEvent {
        seq,
        key: RowKey::activity(seq),
        wallet: addr(1),
        timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
        category: cat,
        coin: Some(SmolStr::new("BTC")),
        listing: None,
        direction: Some(HyperliquidFillDirection::OpenLong),
        transfer_direction: None,
        kind_label: SmolStr::new("Deposit"),
        side: Some(TradeSide::Buy),
        price: Some(95_000.0),
        size: Some(1.5),
        notional_usd: notional,
        closed_pnl: None,
        fee_usd: None,
        hash: None,
        twap_id: Some(7),
        twap_status: Some(HyperliquidTwapStatusKind::Activated),
        is_liquidation: false,
    }
}

#[test]
fn opt_in_default_snapshot_suppression_and_sub_account_inheritance() {
    let tr = translator();
    let mut engine = WalletAlertEngine::new();
    let mut cfg = AlertConfig::default();
    assert!(!cfg.enabled);

    let ev_default = sample_event(1, ActivityCategory::Fill, 100_000.0);
    assert!(
        engine
            .evaluate_activity(&ev_default, "Whale", true, &cfg, false, &tr)
            .is_none()
    );

    cfg.enabled = true;
    let ev_snap = sample_event(2, ActivityCategory::Fill, 100_000.0);
    assert!(
        engine
            .evaluate_activity(&ev_snap, "Whale", true, &cfg, true, &tr)
            .is_none()
    );
    assert!(
        engine
            .evaluate_activity(&ev_snap, "Whale", true, &cfg, false, &tr)
            .is_none()
    );

    let ev_live = sample_event(3, ActivityCategory::Fill, 100_000.0);
    let emitted = engine
        .evaluate_activity(&ev_live, "Whale", true, &cfg, false, &tr)
        .expect("large fill alert");
    assert_eq!(emitted.rule, AlertRuleKind::LargeFill);
    assert_eq!(emitted.sound, WalletSoundKind::LargeFill);
    assert!(emitted.toast.detail.as_deref().unwrap().contains("$100.0K"));

    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![
            WalletEntry {
                address: addr(1),
                alias: SmolStr::new("EnabledParent"),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: 0,
                pinned: false,
                stream_mode: WalletStreamMode::RealtimeWs,
                alerts_enabled: true,
                created_at_ms: 0,
            },
            WalletEntry {
                address: addr(2),
                alias: SmolStr::new("MutedParent"),
                note: SmolStr::default(),
                tags: Vec::new(),
                color_slot: 1,
                pinned: false,
                stream_mode: WalletStreamMode::RestPoll,
                alerts_enabled: false,
                created_at_ms: 0,
            },
        ],
        bundles: Vec::new(),
    };
    let parent_of = |a: EvmAddress| {
        if a == addr(11) {
            Some(addr(1))
        } else if a == addr(12) {
            Some(addr(2))
        } else {
            None
        }
    };
    assert!(resolve_alerts_enabled(&book, addr(1), parent_of));
    assert!(!resolve_alerts_enabled(&book, addr(2), parent_of));
    assert!(resolve_alerts_enabled(&book, addr(11), parent_of));
    assert!(!resolve_alerts_enabled(&book, addr(12), parent_of));
    assert!(!resolve_alerts_enabled(&book, addr(99), parent_of));
}

#[test]
fn all_five_alert_rules_and_liq_distance_hysteresis() {
    let tr = translator();
    let mut engine = WalletAlertEngine::new();
    let cfg = AlertConfig {
        enabled: true,
        min_notional_usd: 25_000,
        liq_distance_threshold_pct: 10,
        ..AlertConfig::default()
    };

    let mut flip = sample_event(10, ActivityCategory::LiquidationOrFlip, 60_000.0);
    flip.direction = Some(HyperliquidFillDirection::LongToShort);
    let em_flip = engine
        .evaluate_activity(&flip, "Whale", true, &cfg, false, &tr)
        .expect("flip");
    assert_eq!(em_flip.rule, AlertRuleKind::PositionFlip);
    assert_eq!(em_flip.sound, WalletSoundKind::LargeFill);

    let mut liq = sample_event(11, ActivityCategory::LiquidationOrFlip, 5_000.0);
    liq.is_liquidation = true;
    liq.direction = Some(HyperliquidFillDirection::LiquidatedCrossLong);
    let em_liq = engine
        .evaluate_activity(&liq, "Whale", true, &cfg, false, &tr)
        .expect("liq");
    assert_eq!(em_liq.rule, AlertRuleKind::Liquidation);
    assert_eq!(em_liq.toast.tone, ToastTone::Danger);
    assert_eq!(em_liq.sound, WalletSoundKind::Liquidation);

    let twap = sample_event(12, ActivityCategory::Twap, 1_000.0);
    let em_twap = engine
        .evaluate_activity(&twap, "Whale", true, &cfg, false, &tr)
        .expect("twap");
    assert_eq!(em_twap.rule, AlertRuleKind::TwapLifecycle);

    let xfer = sample_event(13, ActivityCategory::Transfer, 50_000.0);
    let em_xfer = engine
        .evaluate_activity(&xfer, "Whale", true, &cfg, false, &tr)
        .expect("transfer");
    assert_eq!(em_xfer.rule, AlertRuleKind::LargeTransfer);
    assert_eq!(em_xfer.sound, WalletSoundKind::LargeTransfer);

    let em_d1 = engine
        .evaluate_liq_distance(
            addr(1),
            "Whale",
            "BTC",
            Some(8.5),
            90_000.0,
            true,
            &cfg,
            false,
            &tr,
        )
        .expect("liq distance warning");
    assert_eq!(em_d1.rule, AlertRuleKind::LiquidationDistance);
    assert_eq!(em_d1.toast.tone, ToastTone::Warning);
    assert!(em_d1.toast.detail.as_deref().unwrap().contains("8.50%"));

    assert!(
        engine
            .evaluate_liq_distance(
                addr(1),
                "Whale",
                "BTC",
                Some(7.0),
                89_000.0,
                true,
                &cfg,
                false,
                &tr
            )
            .is_none()
    );
    assert!(
        engine
            .evaluate_liq_distance(
                addr(1),
                "Whale",
                "BTC",
                Some(11.0),
                91_000.0,
                true,
                &cfg,
                false,
                &tr
            )
            .is_none()
    );
    assert!(
        engine
            .evaluate_liq_distance(
                addr(1),
                "Whale",
                "BTC",
                Some(9.0),
                90_000.0,
                true,
                &cfg,
                false,
                &tr
            )
            .is_none()
    );

    assert!(
        engine
            .evaluate_liq_distance(
                addr(1),
                "Whale",
                "BTC",
                Some(13.0),
                93_000.0,
                true,
                &cfg,
                false,
                &tr
            )
            .is_none()
    );
    let em_d2 = engine
        .evaluate_liq_distance(
            addr(1),
            "Whale",
            "BTC",
            Some(4.0),
            85_000.0,
            true,
            &cfg,
            false,
            &tr,
        )
        .expect("re-armed after hysteresis reset");
    assert_eq!(em_d2.toast.tone, ToastTone::Danger);
}
