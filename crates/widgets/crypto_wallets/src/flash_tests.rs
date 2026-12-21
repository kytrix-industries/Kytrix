use kytrix_model::domains::{WalletAssetKind, WalletChain, WalletTxKind};

use crate::{
    engine::{TransferDirection, TransferMeta, TransferTier},
    flash::{
        FlashCandidate, FlashReconcileFlags, FlashTone, NORMAL_FLASH_PEAK_OPACITY, SlotFlashAction,
        WHALE_FLASH_PEAK_OPACITY, WalletFlashTracker,
    },
};

fn meta(id: u64, tier: TransferTier) -> TransferMeta {
    TransferMeta {
        id,
        timestamp_ms: 1_700_000_000_000,
        usd_value: 1_000.0,
        amount_f64: 10.0,
        from_addr: 0,
        to_addr: 1,
        token_id: 0,
        packed: TransferMeta::pack(
            WalletChain::Ethereum,
            TransferDirection::Incoming,
            WalletAssetKind::Erc20,
            WalletTxKind::Transfer,
            1,
            tier,
            false,
            0,
        ),
    }
}

#[test]
fn cubic_decay_burst_damping_and_whale_exemption() {
    let mut tracker = WalletFlashTracker::new();
    let mut actions = Vec::new();
    let row = meta(1, TransferTier::Normal);
    tracker.reconcile(
        &[row],
        &[None],
        &[FlashCandidate {
            id: 1,
            tone: FlashTone::Positive,
            tier: TransferTier::Normal,
        }],
        FlashReconcileFlags {
            now_s: 1.0,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        SlotFlashAction::TriggerFresh {
            tone: FlashTone::Positive,
            peak_opacity,
            ..
        } if (peak_opacity - NORMAL_FLASH_PEAK_OPACITY).abs() < 1e-4
    ));
    let mid_op = tracker.opacity_for(1, 1.17);
    assert!(mid_op > 0.0 && mid_op < NORMAL_FLASH_PEAK_OPACITY * 0.2);

    for i in 2..=30_u64 {
        let r = meta(i, TransferTier::Normal);
        tracker.reconcile(
            &[r],
            &[None],
            &[FlashCandidate {
                id: i,
                tone: FlashTone::Negative,
                tier: TransferTier::Normal,
            }],
            FlashReconcileFlags {
                now_s: 1.1 + (i as f64) * 0.005,
                allow_trigger: true,
                reduce_motion: false,
            },
            &mut actions,
        );
    }
    assert!(tracker.attenuated_triggers_total() > 0);

    let whale = meta(99, TransferTier::Whale);
    tracker.reconcile(
        &[whale],
        &[None],
        &[FlashCandidate {
            id: 99,
            tone: FlashTone::Positive,
            tier: TransferTier::Whale,
        }],
        FlashReconcileFlags {
            now_s: 1.26,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        SlotFlashAction::TriggerFresh {
            peak_opacity,
            ..
        } if (peak_opacity - WHALE_FLASH_PEAK_OPACITY).abs() < 1e-4
    ));
}

#[test]
fn scroll_slot_shift_transfers_remaining_and_reduce_motion_hard_offs() {
    let mut tracker = WalletFlashTracker::new();
    let mut actions = Vec::new();
    let r1 = meta(1, TransferTier::Large);
    let r2 = meta(2, TransferTier::Normal);
    tracker.reconcile(
        &[r1, r2],
        &[None, None],
        &[FlashCandidate {
            id: 1,
            tone: FlashTone::Positive,
            tier: TransferTier::Large,
        }],
        FlashReconcileFlags {
            now_s: 10.0,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );

    tracker.reconcile(
        &[r2, r1],
        &[Some(1), Some(2)],
        &[],
        FlashReconcileFlags {
            now_s: 10.1,
            allow_trigger: false,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::EnsureOff);
    assert!(matches!(
        actions[1],
        SlotFlashAction::TransferRemaining { from_opacity, remaining_s, .. }
            if from_opacity > 0.0 && remaining_s > 0.3
    ));

    tracker.reconcile(
        &[r2, r1],
        &[Some(2), Some(1)],
        &[FlashCandidate {
            id: 2,
            tone: FlashTone::Negative,
            tier: TransferTier::Whale,
        }],
        FlashReconcileFlags {
            now_s: 10.2,
            allow_trigger: true,
            reduce_motion: true,
        },
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![SlotFlashAction::EnsureOff, SlotFlashAction::EnsureOff]
    );
    assert_eq!(tracker.opacity_for(1, 10.25), 0.0);
}
