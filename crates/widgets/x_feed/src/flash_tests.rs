use super::flash::*;

#[test]
fn cubic_decay_runs_for_normal_and_priority_tiers_and_prunes() {
    let mut tracker = XFeedFlashTracker::new();
    tracker.trigger(101, FlashTier::Normal, 10.0, false);
    tracker.trigger(102, FlashTier::Priority, 10.0, false);

    assert!(tracker.has_active(10.0, false));
    assert_eq!(tracker.active_count(10.0), 2);
    assert_eq!(tracker.triggers_total(), 2);
    assert_eq!(tracker.tier(101, 10.0, false), Some(FlashTier::Normal));
    assert_eq!(tracker.tier(102, 10.0, false), Some(FlashTier::Priority));

    assert!((tracker.intensity(101, 10.0, false) - NORMAL_FLASH_PEAK_OPACITY).abs() < 1e-6);
    assert!((tracker.intensity(102, 10.0, false) - PRIORITY_FLASH_PEAK_OPACITY).abs() < 1e-6);

    let i_normal_half = tracker.intensity(101, 10.6, false);
    assert!((i_normal_half - NORMAL_FLASH_PEAK_OPACITY * 0.125).abs() < 1e-5);
    assert_eq!(tracker.intensity(101, 11.2, false), 0.0);

    let i_prio_half = tracker.intensity(102, 10.9, false);
    assert!((i_prio_half - PRIORITY_FLASH_PEAK_OPACITY * 0.125).abs() < 1e-5);
    assert_eq!(tracker.intensity(102, 11.8, false), 0.0);

    tracker.prune(11.8);
    assert_eq!(tracker.active_count(11.8), 0);
}

#[test]
fn reduce_motion_suppresses_and_clears_active_flashes() {
    let mut tracker = XFeedFlashTracker::new();
    tracker.trigger(1, FlashTier::Priority, 5.0, false);
    assert!(tracker.has_active(5.1, false));
    assert_eq!(tracker.intensity(1, 5.1, true), 0.0);
    assert!(!tracker.has_active(5.1, true));
    assert_eq!(tracker.tier(1, 5.1, true), None);

    let mut actions = Vec::new();
    tracker.reconcile_slots(&[Some(1)], &[None], 5.1, true, &mut actions);
    assert_eq!(actions, vec![XFeedSlotFlashAction::EnsureOff]);
    assert_eq!(tracker.active_count(5.1), 0);

    tracker.trigger(2, FlashTier::Normal, 6.0, true);
    assert!(!tracker.has_active(6.0, false));
}

#[test]
fn reconcile_slots_transfers_remaining_across_prepend_without_bleeding() {
    let mut tracker = XFeedFlashTracker::new();
    tracker.trigger(10, FlashTier::Normal, 1.0, false);

    let mut actions = Vec::new();
    tracker.reconcile_slots(
        &[Some(10), Some(9)],
        &[None, None],
        1.0,
        false,
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        XFeedSlotFlashAction::TriggerFresh {
            tier: FlashTier::Normal,
            ..
        }
    ));
    assert_eq!(actions[1], XFeedSlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some(10), Some(9)],
        &[Some(10), Some(9)],
        1.3,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], XFeedSlotFlashAction::KeepRunning);
    assert_eq!(actions[1], XFeedSlotFlashAction::EnsureOff);

    tracker.trigger(11, FlashTier::Priority, 1.6, false);
    tracker.reconcile_slots(
        &[Some(11), Some(10), Some(9)],
        &[Some(10), Some(9), None],
        1.6,
        false,
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        XFeedSlotFlashAction::TriggerFresh {
            tier: FlashTier::Priority,
            ..
        }
    ));
    match actions[1] {
        XFeedSlotFlashAction::TransferRemaining {
            tier,
            from_opacity,
            remaining_s,
        } => {
            assert_eq!(tier, FlashTier::Normal);
            assert!(from_opacity > 0.0 && from_opacity < NORMAL_FLASH_PEAK_OPACITY);
            assert!((remaining_s - 0.6).abs() < 1e-6);
        }
        other => panic!("expected TransferRemaining, got {other:?}"),
    }
    assert_eq!(actions[2], XFeedSlotFlashAction::EnsureOff);
}
