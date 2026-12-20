use smol_str::SmolStr;

use super::flash::*;
use crate::engine::BeatOutcome;

#[test]
fn cubic_decay_runs_over_1800ms_and_prunes_when_expired() {
    let mut tracker = CalendarFlashTracker::new();
    let id = SmolStr::new_static("ev_cpi");
    tracker.trigger(id, BeatOutcome::Stronger, 10.0, false);

    assert!(tracker.has_active(10.0, false));
    assert_eq!(tracker.active_count(10.0), 1);
    assert_eq!(
        tracker.outcome("ev_cpi", 10.0, false),
        Some(BeatOutcome::Stronger)
    );

    let i0 = tracker.intensity("ev_cpi", 10.0, false);
    assert!((i0 - CALENDAR_FLASH_PEAK_OPACITY).abs() < 1e-6);

    let i_half = tracker.intensity("ev_cpi", 10.9, false);
    assert!((i_half - CALENDAR_FLASH_PEAK_OPACITY * 0.125).abs() < 1e-5);

    assert_eq!(tracker.intensity("ev_cpi", 11.8, false), 0.0);
    assert!(!tracker.has_active(11.8, false));

    tracker.prune(11.8);
    assert_eq!(tracker.active_count(11.8), 0);
}

#[test]
fn reduce_motion_suppresses_and_clears_active_flashes() {
    let mut tracker = CalendarFlashTracker::new();
    tracker.trigger(SmolStr::new_static("ev_1"), BeatOutcome::Weaker, 5.0, false);
    assert!(tracker.has_active(5.1, false));
    assert_eq!(tracker.intensity("ev_1", 5.1, true), 0.0);
    assert!(!tracker.has_active(5.1, true));
    assert_eq!(tracker.outcome("ev_1", 5.1, true), None);

    let mut actions = Vec::new();
    tracker.reconcile_slots(&[Some("ev_1")], &[None], 5.1, true, &mut actions);
    assert_eq!(actions, vec![CalendarSlotFlashAction::EnsureOff]);
    assert_eq!(tracker.active_count(5.1), 0);

    tracker.trigger(
        SmolStr::new_static("ev_2"),
        BeatOutcome::Stronger,
        6.0,
        true,
    );
    assert!(!tracker.has_active(6.0, false));
}

#[test]
fn reconcile_slots_triggers_keeps_transfers_across_scroll_and_clears_departed() {
    let mut tracker = CalendarFlashTracker::new();
    tracker.trigger(
        SmolStr::new_static("ev_a"),
        BeatOutcome::Stronger,
        1.0,
        false,
    );
    tracker.trigger(SmolStr::new_static("ev_b"), BeatOutcome::Weaker, 1.0, false);

    let mut actions = Vec::new();
    tracker.reconcile_slots(
        &[Some("ev_a"), Some("ev_b"), Some("ev_c")],
        &[None, None, None],
        1.0,
        false,
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        CalendarSlotFlashAction::TriggerFresh {
            outcome: BeatOutcome::Stronger,
            ..
        }
    ));
    assert!(matches!(
        actions[1],
        CalendarSlotFlashAction::TriggerFresh {
            outcome: BeatOutcome::Weaker,
            ..
        }
    ));
    assert_eq!(actions[2], CalendarSlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some("ev_a"), Some("ev_b"), Some("ev_c")],
        &[
            Some(SmolStr::new_static("ev_a")),
            Some(SmolStr::new_static("ev_b")),
            Some(SmolStr::new_static("ev_c")),
        ],
        1.5,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], CalendarSlotFlashAction::KeepRunning);
    assert_eq!(actions[1], CalendarSlotFlashAction::KeepRunning);
    assert_eq!(actions[2], CalendarSlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some("ev_b"), Some("ev_c"), None],
        &[
            Some(SmolStr::new_static("ev_a")),
            Some(SmolStr::new_static("ev_b")),
            Some(SmolStr::new_static("ev_c")),
        ],
        1.9,
        false,
        &mut actions,
    );
    match actions[0] {
        CalendarSlotFlashAction::TransferRemaining {
            outcome,
            from_opacity,
            remaining_s,
        } => {
            assert_eq!(outcome, BeatOutcome::Weaker);
            assert!(from_opacity > 0.0 && from_opacity < CALENDAR_FLASH_PEAK_OPACITY);
            assert!((remaining_s - 0.9).abs() < 1e-6);
        }
        other => panic!("expected TransferRemaining, got {other:?}"),
    }
    assert_eq!(actions[1], CalendarSlotFlashAction::EnsureOff);
    assert_eq!(actions[2], CalendarSlotFlashAction::EnsureOff);
}
