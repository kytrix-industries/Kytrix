use i18n::{t, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{
    config::CryptoWalletsConfig,
    engine::{TransferDirection, TransferMeta, TransferTier},
    format::format_compact_usd,
    sound::{WalletSoundThrottle, WalletTone},
};

pub const TOAST_BATCH_WINDOW_MS: i64 = 2_000;

#[derive(Clone, Debug)]
struct PendingToastEvent {
    direction: TransferDirection,
    tier: TransferTier,
    symbol: SmolStr,
    amount_display: SmolStr,
    usd_value: f64,
}

#[derive(Clone, Debug, Default)]
pub struct AlertEvaluation {
    pub sound_cue: Option<&'static str>,
    pub toast: Option<ToastItem>,
}

#[derive(Debug, Default)]
pub struct WalletAlertEngine {
    throttle: WalletSoundThrottle,
    batch_started_ms: Option<i64>,
    pending_toasts: Vec<PendingToastEvent>,
}

impl WalletAlertEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.throttle.reset();
        self.batch_started_ms = None;
        self.pending_toasts.clear();
    }

    pub fn has_pending_toasts(&self) -> bool {
        !self.pending_toasts.is_empty()
    }

    pub fn evaluate_transfer(
        &mut self,
        config: &CryptoWalletsConfig,
        meta: &TransferMeta,
        symbol: &str,
        amount_display: &str,
        suppress_alerts: bool,
        now_ms: i64,
        translate: &Translate,
    ) -> AlertEvaluation {
        if suppress_alerts {
            return AlertEvaluation::default();
        }
        if !(meta.usd_value.is_finite() && meta.usd_value >= 0.0) {
            return AlertEvaluation::default();
        }

        let mut out = AlertEvaluation::default();

        if config.sound_enabled && meta.usd_value >= config.min_audio_usd {
            let tone = WalletTone::from_direction_and_tier(meta.direction(), meta.tier());
            if self.throttle.allows(now_ms, tone) {
                out.sound_cue = Some(tone.cue_id().as_str());
            }
        }

        if config.toast_enabled && meta.usd_value >= config.min_toast_usd {
            if self.batch_started_ms.is_none() {
                self.batch_started_ms = Some(now_ms);
            }
            self.pending_toasts.push(PendingToastEvent {
                direction: meta.direction(),
                tier: meta.tier(),
                symbol: SmolStr::new(symbol),
                amount_display: SmolStr::new(amount_display),
                usd_value: meta.usd_value,
            });
            out.toast = self.flush_due_toast(now_ms, translate);
        }

        out
    }

    pub fn flush_due_toast(&mut self, now_ms: i64, translate: &Translate) -> Option<ToastItem> {
        let started = self.batch_started_ms?;
        if self.pending_toasts.is_empty() {
            self.batch_started_ms = None;
            return None;
        }
        if now_ms.saturating_sub(started) < TOAST_BATCH_WINDOW_MS {
            return None;
        }
        let batch = std::mem::take(&mut self.pending_toasts);
        self.batch_started_ms = None;
        Some(build_batch_toast(&batch, translate))
    }

    pub fn flush_all_pending(&mut self, translate: &Translate) -> Option<ToastItem> {
        if self.pending_toasts.is_empty() {
            self.batch_started_ms = None;
            return None;
        }
        let batch = std::mem::take(&mut self.pending_toasts);
        self.batch_started_ms = None;
        Some(build_batch_toast(&batch, translate))
    }
}

fn build_batch_toast(batch: &[PendingToastEvent], translate: &Translate) -> ToastItem {
    let lead = batch
        .iter()
        .max_by(|a, b| a.usd_value.total_cmp(&b.usd_value))
        .expect("non-empty batch");

    let lead_usd = format_compact_usd(lead.usd_value);
    let lead_summary = format_smolstr!(
        "{} {} {} ({})",
        lead.direction.badge_label(),
        lead.amount_display,
        lead.symbol,
        lead_usd
    );

    let tone = if batch.iter().any(|ev| ev.tier == TransferTier::Whale) {
        ToastTone::Warning
    } else {
        ToastTone::Info
    };

    if batch.len() == 1 {
        let title = if lead.tier == TransferTier::Whale {
            format_smolstr!(
                "{} · {}",
                translate.text("widget.crypto_wallets.badge_whale"),
                lead_summary
            )
        } else {
            lead_summary
        };
        return ToastItem::new(tone, title);
    }

    let count = batch.len();
    let title = t!(
        translate,
        "widget.crypto_wallets.toast_batch_title",
        count = count
    );
    let detail = t!(
        translate,
        "widget.crypto_wallets.toast_batch_detail",
        lead = lead_summary,
        count = count
    );
    ToastItem::new(tone, title).detail(detail)
}
