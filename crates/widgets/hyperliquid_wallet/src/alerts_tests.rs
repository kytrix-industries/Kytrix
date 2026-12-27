use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use market_model::{
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidLedgerEvent, HyperliquidTransferDirection,
        HyperliquidUserFill,
    },
    instrument::ListingKey,
    market::TradeSide,
    venue::{HYPERLIQUID_CORE_PERP, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use ui::controls::feedback::ToastTone;

use super::{
    alerts::{AlertBatchInput, WalletAlertEvaluator, WalletAlertEventKind},
    config::{HyperliquidWalletConfig, WalletEntry},
    format::{DisplayPrecision, PRIVACY_MASK},
    sound::WalletTone,
};

fn en_translate() -> Translate {
    Translate::new(embedded(), Locale::En)
}

fn sample_entry() -> WalletEntry {
    let mut e = WalletEntry::new(EvmAddress::from_bytes([0xaa; 20]));
    e.alias = SmolStr::new_static("WhaleOne");
    e
}

fn sample_fill(notional_qty: i64, dir: HyperliquidFillDirection, liq: bool) -> HyperliquidUserFill {
    HyperliquidUserFill {
        address: EvmAddress::from_bytes([0xaa; 20]),
        listing: ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        tid: 1,
        oid: 1,
        hash: Some(EvmTxHash::from_bytes([1; 32])),
        timestamp: UnixMillis::new(1_750_000_000_000).expect("ts"),
        side: TradeSide::Buy,
        quantity: Decimal::from(notional_qty),
        price: Decimal::from(50_000),
        start_position: Decimal::ZERO,
        closed_pnl: Decimal::ZERO,
        fee: Decimal::from(10),
        fee_token: SmolStr::new_static("USDC"),
        crossed: true,
        liquidation: liq,
        direction: Some(dir),
    }
}

#[test]
fn suppresses_snapshots_backfills_warm_and_disabled_flags() {
    let tr = en_translate();
    let precision = DisplayPrecision::money_only();
    let entry = sample_entry();
    let fill = sample_fill(5, HyperliquidFillDirection::OpenLong, false);
    let mut eval = WalletAlertEvaluator::new();

    let cfg_default = HyperliquidWalletConfig::default();
    let out = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg_default,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[&fill],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_000,
        translate: &tr,
    });
    assert!(out.toast.is_none());
    assert!(out.tone.is_none());

    let mut cfg = HyperliquidWalletConfig::default();
    cfg.alerts.enabled = true;
    cfg.alerts.min_notional_usd = 100_000;

    let snap_out = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: true,
        suppress_alerts: false,
        new_fills: &[&fill],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_000,
        translate: &tr,
    });
    assert!(snap_out.toast.is_none());

    let warm_out = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: true,
        new_fills: &[&fill],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_000,
        translate: &tr,
    });
    assert!(warm_out.toast.is_none());

    let mut muted_entry = entry.clone();
    muted_entry.alerts_enabled = false;
    let muted_out = eval.evaluate_batch(AlertBatchInput {
        entry: &muted_entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[&fill],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_000,
        translate: &tr,
    });
    assert!(muted_out.toast.is_none());

    let below_threshold = sample_fill(1, HyperliquidFillDirection::OpenLong, false);
    let small_out = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[&below_threshold],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_000,
        translate: &tr,
    });
    assert!(small_out.toast.is_none());
}

#[test]
fn prioritizes_liquidation_throttles_sound_and_applies_privacy_mask() {
    let tr = en_translate();
    let precision = DisplayPrecision::money_only();
    let entry = WalletEntry::new(EvmAddress::from_bytes([0xbb; 20]));
    let mut cfg = HyperliquidWalletConfig::default();
    cfg.alerts.enabled = true;
    cfg.alerts.min_notional_usd = 50_000;
    cfg.privacy_mode = true;

    let fill = sample_fill(4, HyperliquidFillDirection::OpenLong, false);
    let liq = sample_fill(2, HyperliquidFillDirection::LiquidatedCrossLong, true);
    let mut eval = WalletAlertEvaluator::new();

    let out1 = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[&fill, &liq],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_000,
        translate: &tr,
    });
    assert_eq!(out1.event_kind, Some(WalletAlertEventKind::Liquidation));
    assert_eq!(out1.tone, Some(WalletTone::Liquidation));
    assert_eq!(out1.triggered_count, 2);
    let toast = out1.toast.expect("toast");
    assert_eq!(toast.tone, ToastTone::Danger);
    assert!(toast.title.contains(PRIVACY_MASK));
    assert!(!toast.title.contains("0xbb"));
    let detail = toast.detail.expect("detail");
    assert!(detail.contains(PRIVACY_MASK));
    assert!(!detail.contains("100"));
    assert!(!detail.contains("50000"));

    let out2 = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[&fill],
        new_ledger: &[],
        precision: &precision,
        now_ms: 10_500,
        translate: &tr,
    });
    assert!(out2.toast.is_some());
    assert!(out2.tone.is_none());

    let transfer = HyperliquidLedgerEvent {
        address: entry.address,
        hash: Some(EvmTxHash::from_bytes([0xab; 32])),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::from(250_000)),
        value: Some(Decimal::from(250_000)),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::new(1_750_000_010_000).expect("ts"),
    };
    let out3 = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[],
        new_ledger: &[&transfer],
        precision: &precision,
        now_ms: 10_900,
        translate: &tr,
    });
    assert_eq!(out3.event_kind, Some(WalletAlertEventKind::LargeTransfer));
    assert_eq!(out3.tone, Some(WalletTone::LargeTransfer));
    let t_detail = out3.toast.expect("toast").detail.expect("detail");
    assert!(t_detail.contains(PRIVACY_MASK));
}

#[test]
fn ledger_liquidation_alerts_even_when_large_transfer_disabled() {
    let tr = en_translate();
    let precision = DisplayPrecision::money_only();
    let entry = sample_entry();
    let mut cfg = HyperliquidWalletConfig::default();
    cfg.alerts.enabled = true;
    cfg.alerts.min_notional_usd = 50_000;
    cfg.alerts.large_transfer = false;
    cfg.alerts.liquidation = true;

    let liq_ledger = HyperliquidLedgerEvent {
        address: entry.address,
        hash: Some(EvmTxHash::from_bytes([0x11; 32])),
        kind: SmolStr::new_static("liquidation"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::from(120_000)),
        value: Some(Decimal::from(120_000)),
        transfer_direction: Some(HyperliquidTransferDirection::Outgoing),
        timestamp: UnixMillis::new(1_750_000_020_000).expect("ts"),
    };
    let transfer_ledger = HyperliquidLedgerEvent {
        address: entry.address,
        hash: Some(EvmTxHash::from_bytes([0x22; 32])),
        kind: SmolStr::new_static("deposit"),
        asset: Some(SmolStr::new_static("USDC")),
        amount: Some(Decimal::from(200_000)),
        value: Some(Decimal::from(200_000)),
        transfer_direction: Some(HyperliquidTransferDirection::Incoming),
        timestamp: UnixMillis::new(1_750_000_021_000).expect("ts"),
    };

    let mut eval = WalletAlertEvaluator::new();
    let out = eval.evaluate_batch(AlertBatchInput {
        entry: &entry,
        config: &cfg,
        is_snapshot: false,
        suppress_alerts: false,
        new_fills: &[],
        new_ledger: &[&transfer_ledger, &liq_ledger],
        precision: &precision,
        now_ms: 20_000,
        translate: &tr,
    });
    assert_eq!(out.event_kind, Some(WalletAlertEventKind::Liquidation));
    assert_eq!(out.tone, Some(WalletTone::Liquidation));
    assert_eq!(out.triggered_count, 1);
}
