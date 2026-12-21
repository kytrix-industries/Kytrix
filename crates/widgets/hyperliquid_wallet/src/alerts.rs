use data_core::decimal::Decimal;
use i18n::{t, translate::Translate};
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidLedgerEvent, HyperliquidUserFill},
    market::TradeSide,
};
use smol_str::SmolStr;
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{
    analytics::{fill_notional_usd, is_flip_fill, is_liquidation_fill},
    config::{HyperliquidWalletConfig, WalletEntry},
    format::{DisplayPrecision, PRIVACY_MASK, PrivacyMask, decimal_to_f64, format_compact_usd},
    sound::{WalletSoundThrottle, WalletTone},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WalletAlertEventKind {
    LargeTransfer = 0,
    LargeFill = 1,
    PositionFlip = 2,
    Liquidation = 3,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WalletAlertOutput {
    pub toast: Option<ToastItem>,
    pub tone: Option<WalletTone>,
    pub event_kind: Option<WalletAlertEventKind>,
    pub triggered_count: usize,
}

pub fn fill_direction_label_key(fill: &HyperliquidUserFill) -> &'static str {
    match fill.direction {
        Some(HyperliquidFillDirection::OpenLong) => "widget.hyperliquid_wallet.open_long",
        Some(HyperliquidFillDirection::CloseLong) => "widget.hyperliquid_wallet.close_long",
        Some(HyperliquidFillDirection::OpenShort) => "widget.hyperliquid_wallet.open_short",
        Some(HyperliquidFillDirection::CloseShort) => "widget.hyperliquid_wallet.close_short",
        Some(HyperliquidFillDirection::LongToShort) => "widget.hyperliquid_wallet.long_to_short",
        Some(HyperliquidFillDirection::ShortToLong) => "widget.hyperliquid_wallet.short_to_long",
        Some(
            HyperliquidFillDirection::LiquidatedCrossLong
            | HyperliquidFillDirection::LiquidatedCrossShort
            | HyperliquidFillDirection::LiquidatedIsolatedLong
            | HyperliquidFillDirection::LiquidatedIsolatedShort
            | HyperliquidFillDirection::PartialBorrowLiquidation
            | HyperliquidFillDirection::BackstopBorrowLiquidation,
        ) => "widget.hyperliquid_wallet.liquidated",
        Some(HyperliquidFillDirection::AutoDeleveraging) => {
            "widget.hyperliquid_wallet.auto_deleveraged"
        }
        Some(HyperliquidFillDirection::Buy) => "widget.hyperliquid_wallet.spot_buy",
        Some(HyperliquidFillDirection::Sell) => "widget.hyperliquid_wallet.spot_sell",
        Some(HyperliquidFillDirection::SpotDustConversion) => "widget.hyperliquid_wallet.spot",
        Some(HyperliquidFillDirection::Settlement | HyperliquidFillDirection::NetChildVaults)
        | None => match fill.side {
            TradeSide::Buy => "widget.hyperliquid_wallet.buy",
            TradeSide::Sell => "widget.hyperliquid_wallet.sell",
        },
    }
}

pub fn ledger_kind_label_key(kind: &str) -> &'static str {
    match kind {
        "deposit" => "widget.hyperliquid_wallet.ledger_deposit",
        "withdraw" => "widget.hyperliquid_wallet.ledger_withdraw",
        "accountClassTransfer" => "widget.hyperliquid_wallet.ledger_account_transfer",
        "spotTransfer" => "widget.hyperliquid_wallet.ledger_spot_transfer",
        "subAccountTransfer" => "widget.hyperliquid_wallet.ledger_subaccount_transfer",
        "vaultDeposit" => "widget.hyperliquid_wallet.ledger_vault_deposit",
        "vaultWithdraw" => "widget.hyperliquid_wallet.ledger_vault_withdraw",
        "liquidation" => "widget.hyperliquid_wallet.ledger_liquidation",
        _ => "widget.hyperliquid_wallet.ledger_transfer",
    }
}

pub fn is_live_feed_ledger_kind(kind: &str) -> bool {
    matches!(
        kind,
        "deposit"
            | "withdraw"
            | "internalTransfer"
            | "subAccountTransfer"
            | "accountClassTransfer"
            | "spotTransfer"
            | "vaultDeposit"
            | "vaultWithdraw"
            | "send"
            | "liquidation"
    )
}

#[derive(Clone, Debug)]
enum CandidatePayload<'a> {
    Fill {
        fill: &'a HyperliquidUserFill,
        notional: Decimal,
        kind: WalletAlertEventKind,
    },
    Ledger {
        event: &'a HyperliquidLedgerEvent,
        notional: Decimal,
    },
}

pub struct AlertBatchInput<'a> {
    pub entry: &'a WalletEntry,
    pub config: &'a HyperliquidWalletConfig,
    pub is_snapshot: bool,
    pub suppress_alerts: bool,
    pub new_fills: &'a [&'a HyperliquidUserFill],
    pub new_ledger: &'a [&'a HyperliquidLedgerEvent],
    pub precision: &'a DisplayPrecision,
    pub now_ms: i64,
    pub translate: &'a Translate,
}

#[derive(Clone, Debug, Default)]
pub struct WalletAlertEvaluator {
    sound_throttle: WalletSoundThrottle,
}

impl WalletAlertEvaluator {
    pub const fn new() -> Self {
        Self {
            sound_throttle: WalletSoundThrottle::new(),
        }
    }

    pub fn reset_throttle(&mut self) {
        self.sound_throttle.reset();
    }

    pub fn evaluate_batch(&mut self, input: AlertBatchInput<'_>) -> WalletAlertOutput {
        let AlertBatchInput {
            entry,
            config,
            is_snapshot,
            suppress_alerts,
            new_fills,
            new_ledger,
            precision,
            now_ms,
            translate,
        } = input;
        if is_snapshot || suppress_alerts || !config.alerts.enabled || !entry.alerts_enabled {
            return WalletAlertOutput::default();
        }

        let min_notional = Decimal::from(config.alerts.min_notional_usd);
        let mut best: Option<(WalletAlertEventKind, Decimal, CandidatePayload<'_>)> = None;
        let mut triggered_count = 0usize;

        for &fill in new_fills {
            let notional = fill_notional_usd(fill);
            if notional < min_notional {
                continue;
            }
            let kind = if is_liquidation_fill(fill) {
                if !config.alerts.liquidation {
                    continue;
                }
                WalletAlertEventKind::Liquidation
            } else if is_flip_fill(fill) {
                if !config.alerts.position_flip {
                    continue;
                }
                WalletAlertEventKind::PositionFlip
            } else {
                if !config.alerts.large_fill {
                    continue;
                }
                WalletAlertEventKind::LargeFill
            };

            triggered_count += 1;
            let replace = match &best {
                None => true,
                Some((best_kind, best_notional, _)) => {
                    kind > *best_kind || (kind == *best_kind && notional > *best_notional)
                }
            };
            if replace {
                best = Some((
                    kind,
                    notional,
                    CandidatePayload::Fill {
                        fill,
                        notional,
                        kind,
                    },
                ));
            }
        }

        for &event in new_ledger {
            if !is_live_feed_ledger_kind(event.kind.as_str()) {
                continue;
            }
            let kind = if event.kind.as_str() == "liquidation" {
                if !config.alerts.liquidation {
                    continue;
                }
                WalletAlertEventKind::Liquidation
            } else {
                if !config.alerts.large_transfer {
                    continue;
                }
                WalletAlertEventKind::LargeTransfer
            };
            let notional = event
                .value
                .or(event.amount)
                .map(|d| d.abs())
                .unwrap_or(Decimal::ZERO);
            if notional < min_notional {
                continue;
            }
            triggered_count += 1;
            let replace = match &best {
                None => true,
                Some((best_kind, best_notional, _)) => {
                    kind > *best_kind || (kind == *best_kind && notional > *best_notional)
                }
            };
            if replace {
                best = Some((kind, notional, CandidatePayload::Ledger { event, notional }));
            }
        }

        let Some((best_kind, _, payload)) = best else {
            return WalletAlertOutput::default();
        };

        let wallet_label =
            PrivacyMask::wallet_label(entry.alias.as_str(), entry.address, config.privacy_mode);
        let toast = build_toast(
            &payload,
            wallet_label.as_str(),
            config.privacy_mode,
            precision,
            translate,
        );
        let candidate_tone = match best_kind {
            WalletAlertEventKind::Liquidation => WalletTone::Liquidation,
            WalletAlertEventKind::PositionFlip | WalletAlertEventKind::LargeFill => {
                WalletTone::LargeFill
            }
            WalletAlertEventKind::LargeTransfer => WalletTone::LargeTransfer,
        };
        let tone = self
            .sound_throttle
            .allows_ms(now_ms)
            .then_some(candidate_tone);

        WalletAlertOutput {
            toast: Some(toast),
            tone,
            event_kind: Some(best_kind),
            triggered_count,
        }
    }
}

fn build_toast(
    payload: &CandidatePayload<'_>,
    wallet_label: &str,
    privacy_mode: bool,
    precision: &DisplayPrecision,
    translate: &Translate,
) -> ToastItem {
    match payload {
        CandidatePayload::Fill {
            fill,
            notional,
            kind,
        } => {
            let coin = fill.listing.symbol.as_str();
            let direction = translate.text(fill_direction_label_key(fill));
            let notional_str = if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                format_compact_usd(decimal_to_f64(*notional))
            };
            let price_str = if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                precision.format_listing_price(&fill.listing, fill.price)
            };

            match kind {
                WalletAlertEventKind::Liquidation => {
                    let title = t!(
                        translate,
                        "widget.hyperliquid_wallet.toast_liquidation_title",
                        wallet = wallet_label,
                        direction = direction,
                        coin = coin
                    );
                    let body = t!(
                        translate,
                        "widget.hyperliquid_wallet.toast_liquidation_body",
                        notional = notional_str,
                        price = price_str
                    );
                    ToastItem::new(ToastTone::Danger, title).detail(body)
                }
                WalletAlertEventKind::PositionFlip => {
                    let title = t!(
                        translate,
                        "widget.hyperliquid_wallet.toast_position_flip_title",
                        wallet = wallet_label,
                        coin = coin
                    );
                    let body = t!(
                        translate,
                        "widget.hyperliquid_wallet.toast_position_flip_body",
                        direction = direction,
                        notional = notional_str
                    );
                    ToastItem::new(ToastTone::Warning, title).detail(body)
                }
                WalletAlertEventKind::LargeFill | WalletAlertEventKind::LargeTransfer => {
                    let title = t!(
                        translate,
                        "widget.hyperliquid_wallet.toast_large_fill_title",
                        wallet = wallet_label,
                        direction = direction,
                        coin = coin
                    );
                    let body = t!(
                        translate,
                        "widget.hyperliquid_wallet.toast_large_fill_body",
                        notional = notional_str,
                        price = price_str
                    );
                    ToastItem::new(ToastTone::Info, title).detail(body)
                }
            }
        }
        CandidatePayload::Ledger { event, notional } => {
            let kind_label = translate.text(ledger_kind_label_key(event.kind.as_str()));
            let asset = event.asset.as_deref().unwrap_or("USDC");
            let amount_str = if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                event
                    .amount
                    .map(|amt| precision.format_asset_quantity(asset, amt.abs()))
                    .unwrap_or_else(|| SmolStr::new_static("--"))
            };
            let notional_str = if privacy_mode {
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                format_compact_usd(decimal_to_f64(*notional))
            };
            let title = t!(
                translate,
                "widget.hyperliquid_wallet.toast_large_transfer_title",
                wallet = wallet_label,
                kind = kind_label
            );
            let body = t!(
                translate,
                "widget.hyperliquid_wallet.toast_large_transfer_body",
                amount = amount_str,
                asset = asset,
                notional = notional_str
            );
            ToastItem::new(ToastTone::Info, title).detail(body)
        }
    }
}
