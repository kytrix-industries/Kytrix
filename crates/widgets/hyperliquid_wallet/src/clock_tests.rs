use data_core::time::UnixMillis;

use crate::clock::{ManualWalletClock, SystemWalletClock, WalletClock};

#[test]
fn manual_clock_tracks_sets_and_advances() {
    let clock = ManualWalletClock::new(1_700_000_000_000);
    assert_eq!(clock.now_ms(), 1_700_000_000_000);
    assert!((clock.now_s() - 1_700_000_000.0).abs() < 1e-6);
    assert_eq!(clock.now_unix().as_i64(), 1_700_000_000_000);

    assert_eq!(clock.advance_ms(250), 1_700_000_000_250);
    assert_eq!(clock.advance_secs(5), 1_700_000_005_250);
    assert_eq!(clock.current_ms(), 1_700_000_005_250);

    clock.set_ms(-50);
    assert_eq!(clock.now_ms(), -50);
    assert_eq!(clock.now_unix(), UnixMillis::ZERO);
}

#[test]
fn system_clock_returns_positive_timestamp() {
    let clock = SystemWalletClock;
    assert!(clock.now_ms() > 0);
    assert!(clock.now_s() > 0.0);
    assert!(clock.now_unix().as_i64() > 0);
}
