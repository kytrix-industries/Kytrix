use crate::{
    flash::{
        SlotFlashAction, TICK_FLASH_DURATION_S, TICK_FLASH_PEAK_OPACITY, TickFlashDirection,
        TickFlashTracker,
    },
    model::TopicIdx,
};

#[test]
fn trigger_and_reconcile_tracks_fresh_keep_transfer_and_expiry() {
    let mut tracker = TickFlashTracker::new();
    let t0 = TopicIdx(0);
    let t1 = TopicIdx(1);

    tracker.trigger(t0, true, 10.0, false);
    assert_eq!(tracker.triggers_total(), 1);
    assert!(tracker.has_active(10.1, false));
    assert_eq!(
        tracker.direction(t0, 10.1, false),
        Some(TickFlashDirection::Up)
    );
    assert!((tracker.intensity(t0, 10.0, false) - TICK_FLASH_PEAK_OPACITY).abs() < 1e-5);

    let mut actions = Vec::new();
    tracker.reconcile_slots(
        &[Some(t0), Some(t1)],
        &[None, None],
        10.05,
        false,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![
            SlotFlashAction::TriggerFresh {
                direction: TickFlashDirection::Up,
                peak_opacity: TICK_FLASH_PEAK_OPACITY,
                duration_s: TICK_FLASH_DURATION_S,
            },
            SlotFlashAction::EnsureOff,
        ]
    );

    tracker.reconcile_slots(
        &[Some(t0), Some(t1)],
        &[Some(t0), Some(t1)],
        10.10,
        false,
        &mut actions,
    );
    assert_eq!(
        actions,
        vec![SlotFlashAction::KeepRunning, SlotFlashAction::EnsureOff]
    );

    tracker.reconcile_slots(
        &[Some(t1), Some(t0)],
        &[Some(t0), Some(t1)],
        10.20,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::EnsureOff);
    assert!(matches!(
        actions[1],
        SlotFlashAction::TransferRemaining {
            direction: TickFlashDirection::Up,
            ..
        }
    ));

    tracker.reconcile_slots(
        &[Some(t0)],
        &[Some(t0)],
        10.0 + TICK_FLASH_DURATION_S + 0.1,
        false,
        &mut actions,
    );
    assert_eq!(actions, vec![SlotFlashAction::EnsureOff]);
    assert!(!tracker.has_active(11.0, false));
}

#[test]
fn reduce_motion_suppresses_all_flashes() {
    let mut tracker = TickFlashTracker::new();
    let t0 = TopicIdx(0);
    tracker.trigger(t0, false, 1.0, true);
    assert!(tracker.is_empty());
    assert_eq!(tracker.intensity(t0, 1.0, true), 0.0);

    tracker.trigger(t0, false, 1.0, false);
    assert!(!tracker.is_empty());
    let mut actions = Vec::new();
    tracker.reconcile_slots(&[Some(t0)], &[Some(t0)], 1.1, true, &mut actions);
    assert_eq!(actions, vec![SlotFlashAction::EnsureOff]);
    assert!(tracker.is_empty());
}
