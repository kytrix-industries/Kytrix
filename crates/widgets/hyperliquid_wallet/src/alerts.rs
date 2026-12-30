use ahash::{AHashMap, AHashSet};
use data_core::address::EvmAddress;
use i18n::translate::Translate;
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidTwapStatusKind},
    market::TradeSide,
};
use smol_str::{SmolStr, format_smolstr};
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{
    address_book::AddressBookDocument,
    config::AlertConfig,
    format::{format_compact_usd, format_pct, format_price_with_tick, format_qty_with_step},
    model::{ActivityCategory, ActivityEvent, RowKey},
    sound::WalletSoundKind,
};

pub fn resolve_alerts_enabled(
    book: &AddressBookDocument,
    wallet: EvmAddress,
    parent_lookup: impl Fn(EvmAddress) -> Option<EvmAddress>,
) -> bool {
    if let Some(entry) = book.wallet(wallet) {
        return entry.alerts_enabled;
    }
    if let Some(parent) = parent_lookup(wallet)
        && let Some(entry) = book.wallet(parent)
    {
        return entry.alerts_enabled;
    }
    false
}

pub const LIQ_RISK_RESET_HYSTERESIS_PCT: f64 = 2.0;
const MAX_SEEN_KEYS: usize = 2_048;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AlertWatermarkState {
    pub seen_activity_keys: AHashSet<RowKey>,
    pub liq_risk_armed: AHashMap<(EvmAddress, SmolStr), bool>,
}

impl AlertWatermarkState {
    fn record_key(&mut self, key: RowKey) -> bool {
        if self.seen_activity_keys.len() >= MAX_SEEN_KEYS {
            self.seen_activity_keys.clear();
        }
        self.seen_activity_keys.insert(key)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AlertRuleKind {
    LargeFill,
    PositionFlip,
    Liquidation,
    LiquidationDistance,
    TwapLifecycle,
    LargeTransfer,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlertEmission {
    pub rule: AlertRuleKind,
    pub wallet: EvmAddress,
    pub toast: ToastItem,
    pub sound: WalletSoundKind,
}

#[derive(Clone, Debug, Default)]
pub struct WalletAlertEngine {
    watermarks: AlertWatermarkState,
}

impl WalletAlertEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_watermarks(watermarks: AlertWatermarkState) -> Self {
        Self { watermarks }
    }

    pub fn watermarks(&self) -> &AlertWatermarkState {
        &self.watermarks
    }

    pub fn clone_watermarks(&self) -> AlertWatermarkState {
        self.watermarks.clone()
    }

    pub fn clear_liq_position(&mut self, wallet: EvmAddress, coin: &str) {
        self.watermarks
            .liq_risk_armed
            .remove(&(wallet, SmolStr::new(coin)));
    }

    pub fn evaluate_activity(
        &mut self,
        event: &ActivityEvent,
        wallet_label: &str,
        wallet_alerts_enabled: bool,
        cfg: &AlertConfig,
        is_snapshot_or_resync: bool,
        translate: &Translate,
    ) -> Option<AlertEmission> {
        let is_new = self.watermarks.record_key(event.key);
        if !is_new || is_snapshot_or_resync || !cfg.enabled || !wallet_alerts_enabled {
            return None;
        }

        let min_notional = cfg.min_notional_usd as f64;

        match event.category {
            ActivityCategory::LiquidationOrFlip => {
                if event.is_liquidation || is_liquidation_direction(event.direction) {
                    if !cfg.liquidation {
                        return None;
                    }
                    let coin = event.coin.as_deref().unwrap_or("—");
                    let dir = direction_label(event.direction, translate);
                    let notional = format_compact_usd(event.notional_usd);
                    let price = event.price.map_or_else(
                        || SmolStr::new_static("—"),
                        |p| format_price_with_tick(p, None),
                    );
                    let title = translate.format(
                        "widget.hyperliquid_wallet.alerts.toast_liq_title",
                        &[
                            ("wallet", &wallet_label),
                            ("direction", &dir),
                            ("coin", &coin),
                        ],
                    );
                    let body = translate.format(
                        "widget.hyperliquid_wallet.alerts.toast_liq_body",
                        &[("notional", &notional), ("price", &price)],
                    );
                    return Some(AlertEmission {
                        rule: AlertRuleKind::Liquidation,
                        wallet: event.wallet,
                        toast: ToastItem::new(ToastTone::Danger, title).detail(body),
                        sound: WalletSoundKind::Liquidation,
                    });
                }

                if cfg.position_flip && event.notional_usd >= min_notional {
                    let coin = event.coin.as_deref().unwrap_or("—");
                    let dir = direction_label(event.direction, translate);
                    let notional = format_compact_usd(event.notional_usd);
                    let title = translate.format(
                        "widget.hyperliquid_wallet.alerts.toast_flip_title",
                        &[("wallet", &wallet_label), ("coin", &coin)],
                    );
                    let body = translate.format(
                        "widget.hyperliquid_wallet.alerts.toast_flip_body",
                        &[("direction", &dir), ("notional", &notional)],
                    );
                    return Some(AlertEmission {
                        rule: AlertRuleKind::PositionFlip,
                        wallet: event.wallet,
                        toast: ToastItem::new(ToastTone::Warning, title).detail(body),
                        sound: WalletSoundKind::LargeFill,
                    });
                }
                None
            }
            ActivityCategory::Fill => {
                if !cfg.large_fill || event.notional_usd < min_notional {
                    return None;
                }
                let coin = event.coin.as_deref().unwrap_or("—");
                let dir = direction_label(event.direction, translate);
                let notional = format_compact_usd(event.notional_usd);
                let price = event.price.map_or_else(
                    || SmolStr::new_static("—"),
                    |p| format_price_with_tick(p, None),
                );
                let title = translate.format(
                    "widget.hyperliquid_wallet.alerts.toast_fill_title",
                    &[
                        ("wallet", &wallet_label),
                        ("direction", &dir),
                        ("coin", &coin),
                    ],
                );
                let body = translate.format(
                    "widget.hyperliquid_wallet.alerts.toast_fill_body",
                    &[("notional", &notional), ("price", &price)],
                );
                Some(AlertEmission {
                    rule: AlertRuleKind::LargeFill,
                    wallet: event.wallet,
                    toast: ToastItem::new(ToastTone::Info, title).detail(body),
                    sound: WalletSoundKind::LargeFill,
                })
            }
            ActivityCategory::Twap => {
                if !cfg.twap_lifecycle {
                    return None;
                }
                let status_kind = event.twap_status?;
                if !matches!(
                    status_kind,
                    HyperliquidTwapStatusKind::Activated
                        | HyperliquidTwapStatusKind::Finished
                        | HyperliquidTwapStatusKind::Terminated
                ) {
                    return None;
                }
                let coin = event.coin.as_deref().unwrap_or("—");
                let side = match event.side {
                    Some(TradeSide::Buy) => translate.text("widget.hyperliquid_wallet.orders.buy"),
                    Some(TradeSide::Sell) => {
                        translate.text("widget.hyperliquid_wallet.orders.sell")
                    }
                    None => SmolStr::new_static("—"),
                };
                let size = event.size.map_or_else(
                    || SmolStr::new_static("—"),
                    |s| format_qty_with_step(s, None),
                );
                let status = twap_status_label(status_kind, translate);
                let title = translate.format(
                    "widget.hyperliquid_wallet.alerts.toast_twap_title",
                    &[("wallet", &wallet_label), ("coin", &coin)],
                );
                let body = translate.format(
                    "widget.hyperliquid_wallet.alerts.toast_twap_body",
                    &[
                        ("side", &side),
                        ("size", &size),
                        ("coin", &coin),
                        ("status", &status),
                    ],
                );
                Some(AlertEmission {
                    rule: AlertRuleKind::TwapLifecycle,
                    wallet: event.wallet,
                    toast: ToastItem::new(ToastTone::Info, title).detail(body),
                    sound: WalletSoundKind::LargeFill,
                })
            }
            ActivityCategory::Transfer => {
                if !cfg.large_transfer || event.notional_usd < min_notional {
                    return None;
                }
                let kind = event.kind_label.as_str();
                let asset = event.coin.as_deref().unwrap_or("USDC");
                let amount = event.size.map_or_else(
                    || SmolStr::new_static("—"),
                    |s| format_qty_with_step(s, None),
                );
                let notional = format_compact_usd(event.notional_usd);
                let title = translate.format(
                    "widget.hyperliquid_wallet.alerts.toast_transfer_title",
                    &[("wallet", &wallet_label), ("kind", &kind)],
                );
                let body = translate.format(
                    "widget.hyperliquid_wallet.alerts.toast_transfer_body",
                    &[
                        ("amount", &amount),
                        ("asset", &asset),
                        ("notional", &notional),
                    ],
                );
                Some(AlertEmission {
                    rule: AlertRuleKind::LargeTransfer,
                    wallet: event.wallet,
                    toast: ToastItem::new(ToastTone::Info, title).detail(body),
                    sound: WalletSoundKind::LargeTransfer,
                })
            }
        }
    }

    pub fn evaluate_liq_distance(
        &mut self,
        wallet: EvmAddress,
        wallet_label: &str,
        coin: &str,
        distance_pct: Option<f64>,
        mark_px: f64,
        wallet_alerts_enabled: bool,
        cfg: &AlertConfig,
        is_snapshot_or_resync: bool,
        translate: &Translate,
    ) -> Option<AlertEmission> {
        let key = (wallet, SmolStr::new(coin));
        let Some(dist) = distance_pct.filter(|d| d.is_finite()) else {
            self.watermarks.liq_risk_armed.remove(&key);
            return None;
        };

        let threshold = f64::from(cfg.liq_distance_threshold_pct);
        let reset_threshold = threshold + LIQ_RISK_RESET_HYSTERESIS_PCT;
        let armed = self
            .watermarks
            .liq_risk_armed
            .get(&key)
            .copied()
            .unwrap_or(false);

        if dist >= reset_threshold {
            self.watermarks.liq_risk_armed.insert(key, false);
            return None;
        }
        if dist >= threshold {
            return None;
        }

        if armed {
            return None;
        }
        self.watermarks.liq_risk_armed.insert(key, true);

        if is_snapshot_or_resync
            || !cfg.enabled
            || !cfg.liq_distance_warning
            || !wallet_alerts_enabled
        {
            return None;
        }

        let distance_str = format_pct(dist);
        let price_str = format_price_with_tick(mark_px, None);
        let title = translate.format(
            "widget.hyperliquid_wallet.alerts.toast_liq_dist_title",
            &[("wallet", &wallet_label)],
        );
        let body = translate.format(
            "widget.hyperliquid_wallet.alerts.toast_liq_dist_body",
            &[
                ("coin", &coin),
                ("distance", &distance_str),
                ("price", &price_str),
            ],
        );
        let tone = if dist < 5.0 {
            ToastTone::Danger
        } else {
            ToastTone::Warning
        };
        Some(AlertEmission {
            rule: AlertRuleKind::LiquidationDistance,
            wallet,
            toast: ToastItem::new(tone, title).detail(body),
            sound: WalletSoundKind::Liquidation,
        })
    }
}

fn is_liquidation_direction(dir: Option<HyperliquidFillDirection>) -> bool {
    matches!(
        dir,
        Some(
            HyperliquidFillDirection::LiquidatedCrossLong
                | HyperliquidFillDirection::LiquidatedCrossShort
                | HyperliquidFillDirection::LiquidatedIsolatedLong
                | HyperliquidFillDirection::LiquidatedIsolatedShort
                | HyperliquidFillDirection::PartialBorrowLiquidation
                | HyperliquidFillDirection::BackstopBorrowLiquidation
                | HyperliquidFillDirection::AutoDeleveraging
        )
    )
}

fn direction_label(dir: Option<HyperliquidFillDirection>, translate: &Translate) -> SmolStr {
    let key = match dir {
        Some(HyperliquidFillDirection::OpenLong) => {
            "widget.hyperliquid_wallet.activity.dir_open_long"
        }
        Some(HyperliquidFillDirection::CloseLong) => {
            "widget.hyperliquid_wallet.activity.dir_close_long"
        }
        Some(HyperliquidFillDirection::OpenShort) => {
            "widget.hyperliquid_wallet.activity.dir_open_short"
        }
        Some(HyperliquidFillDirection::CloseShort) => {
            "widget.hyperliquid_wallet.activity.dir_close_short"
        }
        Some(HyperliquidFillDirection::LongToShort) => {
            "widget.hyperliquid_wallet.activity.dir_long_to_short"
        }
        Some(HyperliquidFillDirection::ShortToLong) => {
            "widget.hyperliquid_wallet.activity.dir_short_to_long"
        }
        Some(HyperliquidFillDirection::AutoDeleveraging) => {
            "widget.hyperliquid_wallet.activity.dir_adl"
        }
        Some(
            HyperliquidFillDirection::LiquidatedCrossLong
            | HyperliquidFillDirection::LiquidatedCrossShort
            | HyperliquidFillDirection::LiquidatedIsolatedLong
            | HyperliquidFillDirection::LiquidatedIsolatedShort
            | HyperliquidFillDirection::PartialBorrowLiquidation
            | HyperliquidFillDirection::BackstopBorrowLiquidation,
        ) => "widget.hyperliquid_wallet.activity.dir_liquidated",
        Some(HyperliquidFillDirection::Buy) => "widget.hyperliquid_wallet.activity.dir_spot_buy",
        Some(HyperliquidFillDirection::Sell) => "widget.hyperliquid_wallet.activity.dir_spot_sell",
        _ => return format_smolstr!("Fill"),
    };
    translate.text(key)
}

fn twap_status_label(status: HyperliquidTwapStatusKind, translate: &Translate) -> SmolStr {
    let key = match status {
        HyperliquidTwapStatusKind::Activated => "widget.hyperliquid_wallet.orders.status_running",
        HyperliquidTwapStatusKind::Finished => "widget.hyperliquid_wallet.orders.status_completed",
        HyperliquidTwapStatusKind::Terminated | HyperliquidTwapStatusKind::Stopped => {
            "widget.hyperliquid_wallet.orders.status_terminated"
        }
        _ => "widget.hyperliquid_wallet.orders.status_open",
    };
    translate.text(key)
}
