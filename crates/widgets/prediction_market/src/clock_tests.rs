use crate::clock::{
    ManualPredictionClock, PredictionClock, SCANNER_AUTO_REFRESH_INTERVAL_MS,
    ScannerRefreshSchedule, SystemPredictionClock,
};

#[test]
fn manual_clock_advances_and_clamps_non_negative() {
    let clock = ManualPredictionClock::new(-500);
    assert_eq!(clock.now_ms(), 0);

    clock.set(1_700_000_000_000);
    assert_eq!(clock.now_ms(), 1_700_000_000_000);
    assert_eq!(clock.now_unix().as_i64(), 1_700_000_000_000);

    assert_eq!(clock.advance_secs(30), 1_700_000_030_000);
    assert_eq!(clock.advance_ms(-5_000), 1_700_000_025_000);
    assert_eq!(clock.advance_ms(i64::MIN), 0);
}

#[test]
fn system_clock_produces_positive_epoch_millis() {
    let clock = SystemPredictionClock;
    assert!(clock.now_ms() > 0);
    assert!(clock.now_unix().as_i64() > 0);
}

#[test]
fn scanner_refresh_schedule_gates_on_visibility_and_30s_interval() {
    let clock = ManualPredictionClock::new(100_000);
    let mut sched = ScannerRefreshSchedule::default();
    assert_eq!(sched.interval_ms(), SCANNER_AUTO_REFRESH_INTERVAL_MS);

    assert!(!sched.is_due(clock.now_ms(), false));
    assert!(sched.is_due(clock.now_ms(), true));
    assert_eq!(sched.seconds_until_refresh(clock.now_ms()), 0);
    assert_eq!(sched.elapsed_ms(clock.now_ms()), None);

    sched.mark_refreshed(clock.now_ms());
    assert!(!sched.is_due(clock.now_ms(), true));
    assert_eq!(sched.seconds_until_refresh(clock.now_ms()), 30);

    clock.advance_ms(14_200);
    assert!(!sched.is_due(clock.now_ms(), true));
    assert_eq!(sched.seconds_until_refresh(clock.now_ms()), 16);
    assert_eq!(sched.elapsed_ms(clock.now_ms()), Some(14_200));

    clock.advance_ms(15_800);
    assert!(!sched.is_due(clock.now_ms(), false));
    assert!(sched.is_due(clock.now_ms(), true));
    assert_eq!(sched.seconds_until_refresh(clock.now_ms()), 0);

    sched.reset();
    assert!(sched.is_due(clock.now_ms(), true));
    assert_eq!(sched.last_refresh_ms(), None);
}
