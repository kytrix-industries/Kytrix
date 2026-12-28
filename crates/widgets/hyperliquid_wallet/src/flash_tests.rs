use ui::theme::{MarketColorScheme, TerminalPalette};

use crate::{
    flash::{
        SlotFlashAction, TICK_FLASH_DURATION_S, TICK_FLASH_PEAK_OPACITY, TickFlashDirection,
        TickFlashTracker,
    },
    model::RowKey,
};

#[test]
fn quadratic_decay_and_reduce_motion_bypass() {
    let mut tracker = TickFlashTracker::new();
    let k1 = RowKey(1);

    tracker.trigger(k1, true, 10.0, false);
    assert_eq!(tracker.triggers_total(), 1);
    assert!(tracker.has_active(10.0, false));
    assert_eq!(
        tracker.direction(k1, 10.1, false),
        Some(TickFlashDirection::Up)
    );

    let at_start = tracker.intensity(k1, 10.0, false);
    let at_mid = tracker.intensity(k1, 10.0 + TICK_FLASH_DURATION_S * 0.5, false);
    let at_end = tracker.intensity(k1, 10.0 + TICK_FLASH_DURATION_S, false);
    assert!((at_start - TICK_FLASH_PEAK_OPACITY).abs() < 1e-6);
    assert!((at_mid - TICK_FLASH_PEAK_OPACITY * 0.25).abs() < 1e-5);
    assert_eq!(at_end, 0.0);

    assert_eq!(tracker.intensity(k1, 10.1, true), 0.0);
    assert!(!tracker.has_active(10.1, true));
    tracker.trigger(RowKey(2), false, 10.2, true);
    assert!(tracker.is_empty());
}

#[test]
fn reconcile_slots_handles_fresh_keep_transfer_and_off() {
    let mut tracker = TickFlashTracker::new();
    let k1 = RowKey(11);
    let k2 = RowKey(22);
    let mut actions = Vec::new();

    tracker.trigger(k1, false, 5.0, false);
    tracker.reconcile_slots(&[Some(k1), None], &[None, None], 5.0, false, &mut actions);
    assert_eq!(actions.len(), 2);
    assert!(matches!(
        actions[0],
        SlotFlashAction::TriggerFresh {
            direction: TickFlashDirection::Down,
            ..
        }
    ));
    assert_eq!(actions[1], SlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some(k1), Some(k2)],
        &[Some(k1), None],
        5.1,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::KeepRunning);
    assert_eq!(actions[1], SlotFlashAction::EnsureOff);

    tracker.reconcile_slots(
        &[Some(k2), Some(k1)],
        &[Some(k1), Some(k2)],
        5.2,
        false,
        &mut actions,
    );
    assert_eq!(actions[0], SlotFlashAction::EnsureOff);
    assert!(matches!(
        actions[1],
        SlotFlashAction::TransferRemaining {
            direction: TickFlashDirection::Down,
            ..
        }
    ));

    tracker.reconcile_slots(
        &[Some(k2), Some(k1)],
        &[Some(k2), Some(k1)],
        5.25,
        true,
        &mut actions,
    );
    assert_eq!(actions, vec![SlotFlashAction::EnsureOff; 2]);
    assert!(tracker.is_empty());
}

#[test]
fn flash_direction_follows_market_color_scheme() {
    let intl = TerminalPalette::resolve(MarketColorScheme::International);
    let asia = TerminalPalette::resolve(MarketColorScheme::Asia);
    assert_eq!(TickFlashDirection::Up.color(&intl), intl.market_up);
    assert_eq!(TickFlashDirection::Down.color(&intl), intl.market_down);
    assert_eq!(TickFlashDirection::Up.color(&asia), asia.market_up);
    assert_ne!(
        TickFlashDirection::Up.color(&intl),
        TickFlashDirection::Up.color(&asia)
    );
}
