use data_core::time::UnixMillis;
use time::UtcOffset;

use crate::clock::{
    ManualMarketIndicesClock, MarketIndicesClock, SystemMarketIndicesClock, format_hhmm,
    format_hhmmss, now_sec, now_timestamp,
};

#[test]
fn manual_clock_tracks_and_advances() {
    let clock = ManualMarketIndicesClock::from_i64(1_700_000_000_000);
    assert_eq!(clock.now_ms().as_i64(), 1_700_000_000_000);
    assert_eq!(now_sec(&clock), 1_700_000_000);
    assert_eq!(now_timestamp(&clock).as_second(), 1_700_000_000);

    clock.advance_ms(1_500);
    assert_eq!(clock.now_ms().as_i64(), 1_700_000_001_500);

    clock.set(UnixMillis::ZERO);
    assert_eq!(clock.now_ms(), UnixMillis::ZERO);

    let default_clock = ManualMarketIndicesClock::default();
    assert_eq!(default_clock.now_ms(), UnixMillis::ZERO);
    default_clock.set_i64(-50);
    assert_eq!(default_clock.now_ms(), UnixMillis::ZERO);
}

#[test]
fn system_clock_returns_positive_timestamp() {
    let clock = SystemMarketIndicesClock;
    assert!(clock.now_ms().as_i64() > 0);
}

#[test]
fn format_hhmmss_and_hhmm_respect_offset_and_bounds() {
    let ts = 1_704_067_200_000;
    assert_eq!(format_hhmmss(ts, UtcOffset::UTC), "00:00:00");
    assert_eq!(format_hhmm(ts, UtcOffset::UTC), "00:00");

    let plus_eight = UtcOffset::from_hms(8, 0, 0).expect("offset");
    assert_eq!(format_hhmmss(ts + 5_000, plus_eight), "08:00:05");
    assert_eq!(format_hhmm(ts + 65_000, plus_eight), "08:01");

    assert_eq!(format_hhmmss(-1, UtcOffset::UTC), "--:--:--");
    assert_eq!(format_hhmm(-1, UtcOffset::UTC), "--:--");
}
