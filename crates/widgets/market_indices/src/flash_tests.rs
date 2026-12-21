use smol_str::SmolStr;

use crate::{
    flash::{
        INDEX_FLASH_DURATION_S, INDEX_FLASH_PEAK_OPACITY, IndexFlashTracker, IndexSlotFlashAction,
    },
    model::{MarketIndexDirection, MarketIndexTopic},
};

#[test]
fn cubic_decay_burst_clamp_and_reduce_motion() {
    let mut tracker = IndexFlashTracker::new();
    let spx = MarketIndexTopic::from_code(".SPX").expect("topic");
    tracker.trigger(&spx, MarketIndexDirection::Up, 1.0, false);
    assert!((tracker.intensity(".SPX", 1.0, false) - INDEX_FLASH_PEAK_OPACITY).abs() < 1e-6);
    let mid = tracker.intensity(".SPX", 1.0 + INDEX_FLASH_DURATION_S * 0.5, false);
    assert!((mid - INDEX_FLASH_PEAK_OPACITY * 0.125).abs() < 1e-5);
    assert_eq!(
        tracker.intensity(".SPX", 1.0 + INDEX_FLASH_DURATION_S, false),
        0.0
    );

    tracker.trigger(&spx, MarketIndexDirection::Down, 1.05, false);
    assert_eq!(tracker.triggers_total(), 1);

    for i in 0..30usize {
        let code = format!("IDX_{i}");
        let topic = MarketIndexTopic::from_code(&code).expect("topic");
        tracker.trigger(&topic, MarketIndexDirection::Up, 2.0, false);
    }
    let burst_intensity = tracker.intensity("IDX_28", 2.0, false);
    assert!(burst_intensity < INDEX_FLASH_PEAK_OPACITY);

    tracker.trigger(&spx, MarketIndexDirection::Up, 3.0, true);
    assert!(!tracker.has_active(3.0, true));
    assert_eq!(tracker.intensity(".SPX", 3.0, true), 0.0);
}

#[test]
fn reconcile_slots_handles_fresh_keep_transfer_and_off() {
    let mut tracker = IndexFlashTracker::new();
    let spx = MarketIndexTopic::from_code(".SPX").expect("topic");
    tracker.trigger(&spx, MarketIndexDirection::Up, 10.0, false);

    let mut actions = Vec::new();
    tracker.reconcile_slots(
        &[Some(".SPX"), Some(".DJI")],
        &[None, None],
        10.1,
        false,
        &mut actions,
    );
    assert!(matches!(
        actions[0],
        IndexSlotFlashAction::TriggerFresh {
            direction: MarketIndexDirection::Up,
            ..
        }
    ));
    assert_eq!(actions[1], IndexSlotFlashAction::EnsureOff);

    let prev = [
        Some(SmolStr::new_static(".SPX")),
        Some(SmolStr::new_static(".DJI")),
    ];
    tracker.reconcile_slots(
        &[Some(".SPX"), Some(".DJI")],
        &prev,
        10.2,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], IndexSlotFlashAction::KeepRunning);

    tracker.reconcile_slots(
        &[Some(".DJI"), Some(".SPX")],
        &prev,
        10.3,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], IndexSlotFlashAction::EnsureOff);
    assert!(matches!(
        actions[1],
        IndexSlotFlashAction::TransferRemaining {
            direction: MarketIndexDirection::Up,
            ..
        }
    ));
}
