use smol_str::SmolStr;

use super::flash::*;

#[test]
fn cubic_decay_runs_over_1600ms_and_prunes_expired() {
    let mut tracker = NewsFlashTracker::new();
    tracker.trigger(
        SmolStr::new_static("w1"),
        NewsFlashKind::Priority,
        10.0,
        false,
    );

    assert!(tracker.has_active(10.0, false));
    assert_eq!(tracker.active_count(10.0), 1);
    assert_eq!(tracker.triggers_total(), 1);
    assert_eq!(
        tracker.kind("w1", 10.0, false),
        Some(NewsFlashKind::Priority)
    );

    let i0 = tracker.intensity("w1", 10.0, false);
    assert!((i0 - NEWS_FLASH_PEAK_OPACITY).abs() < 1e-6);

    let i_half = tracker.intensity("w1", 10.8, false);
    assert!((i_half - NEWS_FLASH_PEAK_OPACITY * 0.125).abs() < 1e-5);

    assert_eq!(tracker.intensity("w1", 11.6, false), 0.0);
    assert!(!tracker.has_active(11.6, false));

    tracker.prune(11.6);
    assert_eq!(tracker.active_count(11.6), 0);
}

#[test]
fn reduce_motion_zeroes_intensity_and_clears_active_gates() {
    let mut tracker = NewsFlashTracker::new();
    tracker.trigger(
        SmolStr::new_static("w1"),
        NewsFlashKind::Standard,
        5.0,
        false,
    );
    assert!(tracker.has_active(5.1, false));
    assert_eq!(tracker.intensity("w1", 5.1, true), 0.0);
    assert!(!tracker.has_active(5.1, true));
    assert_eq!(tracker.kind("w1", 5.1, true), None);

    let mut actions = Vec::new();
    tracker.reconcile_slots(&[Some("w1")], &[None], 5.1, true, &mut actions);
    assert_eq!(actions, vec![NewsSlotFlashAction::EnsureOff]);
    assert_eq!(tracker.active_count(5.1), 0);

    tracker.trigger(
        SmolStr::new_static("w2"),
        NewsFlashKind::Priority,
        6.0,
        true,
    );
    assert!(!tracker.has_active(6.0, false));
}

#[test]
fn reconcile_slots_handles_fresh_keep_transfer_and_clear() {
    let mut tracker = NewsFlashTracker::new();
    tracker.trigger(
        SmolStr::new_static("w1"),
        NewsFlashKind::Priority,
        1.0,
        false,
    );
    tracker.trigger(
        SmolStr::new_static("w2"),
        NewsFlashKind::Standard,
        1.0,
        false,
    );

    let mut actions = Vec::new();
    tracker.reconcile_slots(
        &[Some("w1"), Some("w2"), Some("w3")],
        &[None, None, None],
        1.0,
        false,
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        NewsSlotFlashAction::TriggerFresh {
            kind: NewsFlashKind::Priority,
            ..
        }
    ));
    assert!(matches!(
        actions[1],
        NewsSlotFlashAction::TriggerFresh {
            kind: NewsFlashKind::Standard,
            ..
        }
    ));
    assert_eq!(actions[2], NewsSlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some("w1"), Some("w2"), Some("w3")],
        &[
            Some(SmolStr::new_static("w1")),
            Some(SmolStr::new_static("w2")),
            Some(SmolStr::new_static("w3")),
        ],
        1.4,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], NewsSlotFlashAction::KeepRunning);
    assert_eq!(actions[1], NewsSlotFlashAction::KeepRunning);
    assert_eq!(actions[2], NewsSlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some("w2"), Some("w3"), None],
        &[
            Some(SmolStr::new_static("w1")),
            Some(SmolStr::new_static("w2")),
            Some(SmolStr::new_static("w3")),
        ],
        1.8,
        false,
        &mut actions,
    );
    match actions[0] {
        NewsSlotFlashAction::TransferRemaining {
            kind,
            from_opacity,
            remaining_s,
        } => {
            assert_eq!(kind, NewsFlashKind::Standard);
            assert!(from_opacity > 0.0 && from_opacity < NEWS_FLASH_PEAK_OPACITY);
            assert!((remaining_s - 0.8).abs() < 1e-6);
        }
        other => panic!("expected TransferRemaining, got {other:?}"),
    }
    assert_eq!(actions[1], NewsSlotFlashAction::EnsureOff);
    assert_eq!(actions[2], NewsSlotFlashAction::EnsureOff);

    tracker.clear();
    assert_eq!(tracker.active_count(1.8), 0);
}
