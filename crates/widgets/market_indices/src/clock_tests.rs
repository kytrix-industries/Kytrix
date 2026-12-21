use data_core::time::UnixMillis;

use crate::clock::{ManualIndicesClock, MarketIndicesClock, SystemIndicesClock, now_timestamp};

#[test]
fn manual_clock_advances_and_clamps_non_negative() {
    let clock = ManualIndicesClock::from_i64(1_000);
    assert_eq!(clock.now_ms().as_i64(), 1_000);

    let advanced = clock.advance_ms(2_500);
    assert_eq!(advanced.as_i64(), 3_500);
    assert_eq!(clock.now_ms().as_i64(), 3_500);

    let clamped = clock.advance_ms(-10_000);
    assert_eq!(clamped, UnixMillis::ZERO);
    assert_eq!(clock.now_ms(), UnixMillis::ZERO);

    clock.set(UnixMillis::new(42_000).expect("ts"));
    assert_eq!(clock.now_ms().as_i64(), 42_000);
    clock.set_i64(-5);
    assert_eq!(clock.now_ms().as_i64(), 0);
}

#[test]
fn system_clock_and_timestamp_conversion_are_valid() {
    let sys = SystemIndicesClock;
    let now = sys.now_ms();
    assert!(now.as_i64() > 0);
    let ts = now_timestamp(UnixMillis::new(1_700_000_000_123).expect("ts"));
    assert_eq!(ts.as_millisecond(), 1_700_000_000_123);
}
