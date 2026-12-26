use crate::flash::{
    X_FEED_FLASH_DURATION_S, X_FEED_FLASH_PEAK_OPACITY, XFeedFlashTracker, XFeedSlotFlashAction,
};

#[test]
fn flash_tracker_decays_and_reconciles_slot_transfers() {
    let mut tracker = XFeedFlashTracker::new();
    tracker.trigger(101, 10.0, false);
    assert_eq!(tracker.triggers_total(), 1);
    assert!(tracker.has_active(10.0, false));
    assert!((tracker.intensity(101, 10.0, false) - X_FEED_FLASH_PEAK_OPACITY).abs() < 1e-6);

    let mut actions = Vec::new();
    tracker.reconcile_slots(
        &[Some(101), Some(202)],
        &[None, None],
        10.0,
        false,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![
            XFeedSlotFlashAction::TriggerFresh {
                peak_opacity: X_FEED_FLASH_PEAK_OPACITY,
                duration_s: X_FEED_FLASH_DURATION_S,
            },
            XFeedSlotFlashAction::EnsureOff,
        ]
    );

    tracker.reconcile_slots(
        &[Some(101), Some(202)],
        &[Some(101), Some(202)],
        10.4,
        false,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![
            XFeedSlotFlashAction::KeepRunning,
            XFeedSlotFlashAction::EnsureOff
        ]
    );

    tracker.reconcile_slots(
        &[Some(202), Some(101)],
        &[Some(101), Some(202)],
        10.8,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], XFeedSlotFlashAction::EnsureOff);
    match actions[1] {
        XFeedSlotFlashAction::TransferRemaining {
            from_opacity,
            remaining_s,
        } => {
            assert!(from_opacity > 0.0 && from_opacity < X_FEED_FLASH_PEAK_OPACITY);
            assert!((remaining_s - 0.8).abs() < 1e-6);
        }
        other => panic!("expected TransferRemaining, got {other:?}"),
    }

    assert_eq!(
        tracker.intensity(101, 10.0 + X_FEED_FLASH_DURATION_S, false),
        0.0
    );
    assert!(!tracker.has_active(10.0 + X_FEED_FLASH_DURATION_S, false));
}

#[test]
fn flash_tracker_is_noop_under_reduce_motion_and_nan() {
    let mut tracker = XFeedFlashTracker::new();
    tracker.trigger(1, 5.0, true);
    assert_eq!(tracker.triggers_total(), 0);
    assert!(!tracker.has_active(5.0, true));

    tracker.trigger(2, f64::NAN, false);
    assert_eq!(tracker.triggers_total(), 0);

    tracker.trigger(3, 5.0, false);
    assert!(tracker.has_active(5.1, false));
    let mut actions = Vec::new();
    tracker.reconcile_slots(&[Some(3)], &[Some(3)], 5.1, true, &mut actions);
    assert_eq!(actions, vec![XFeedSlotFlashAction::EnsureOff]);
    assert_eq!(tracker.active_count(5.1), 0);
}
