use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use time::{Date, Month, UtcOffset};

use super::clock::*;

fn test_translate(locale: Locale) -> Translate {
    Translate::new(embedded(), locale)
}

fn utc_ms(year: i32, month: Month, day: u8, hour: u8, min: u8, sec: u8) -> i64 {
    Date::from_calendar_date(year, month, day)
        .expect("date")
        .with_hms(hour, min, sec)
        .expect("hms")
        .assume_utc()
        .unix_timestamp()
        * 1_000
}

#[test]
fn manual_and_system_clock_behave_deterministically() {
    let initial = UnixMillis::new(1_750_000_000_000).expect("ts");
    let clock = ManualXFeedClock::new(initial);
    assert_eq!(clock.now_ms(), initial);

    let next = clock.advance_ms(1_500);
    assert_eq!(next.as_i64(), 1_750_000_001_500);

    clock.set(UnixMillis::new(1_760_000_000_000).expect("ts"));
    assert_eq!(clock.now_ms().as_i64(), 1_760_000_000_000);

    clock.set_i64(-100);
    assert_eq!(clock.now_ms().as_i64(), 0);

    let sys = SystemXFeedClock;
    assert!(sys.now_ms().as_i64() > 0);
}

#[test]
fn relative_time_formats_seconds_minutes_hours_dates_and_clamps_negative() {
    let en = test_translate(Locale::En);
    let zh = test_translate(Locale::ZhCn);
    let now_ms = utc_ms(2026, Month::May, 14, 12, 0, 0);

    assert_eq!(
        format_relative_time(now_ms + 5_000, now_ms, UtcOffset::UTC, &en),
        "0s ago"
    );
    assert_eq!(
        format_relative_time(now_ms + 5_000, now_ms, UtcOffset::UTC, &zh),
        "0秒前"
    );
    assert_eq!(
        format_relative_time(now_ms - 42_000, now_ms, UtcOffset::UTC, &en),
        "42s ago"
    );
    assert_eq!(
        format_relative_time(now_ms - 5 * 60_000, now_ms, UtcOffset::UTC, &en),
        "5m ago"
    );
    assert_eq!(
        format_relative_time(now_ms - 3 * 3_600_000, now_ms, UtcOffset::UTC, &en),
        "3h ago"
    );

    let same_year_ms = utc_ms(2026, Month::March, 2, 10, 0, 0);
    assert_eq!(
        format_relative_time(same_year_ms, now_ms, UtcOffset::UTC, &en),
        "3/2"
    );
    assert_eq!(
        format_relative_time(same_year_ms, now_ms, UtcOffset::UTC, &zh),
        "3月2日"
    );

    let prev_year_ms = utc_ms(2025, Month::December, 31, 23, 0, 0);
    assert_eq!(
        format_relative_time(prev_year_ms, now_ms, UtcOffset::UTC, &en),
        "2025/12/31"
    );
    assert_eq!(
        format_relative_time(prev_year_ms, now_ms, UtcOffset::UTC, &zh),
        "2025年12月31日"
    );

    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("offset");
    assert_eq!(
        format_relative_time(prev_year_ms, now_ms, utc_plus_8, &en),
        "1/1"
    );
}

#[test]
fn absolute_time_and_count_formatting_handle_boundaries() {
    let ts_ms = utc_ms(2026, Month::May, 14, 18, 30, 5);
    assert_eq!(
        format_absolute_time(ts_ms, UtcOffset::UTC),
        "2026-05-14 18:30:05"
    );
    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("offset");
    assert_eq!(
        format_absolute_time(ts_ms, utc_plus_8),
        "2026-05-15 02:30:05"
    );
    assert_eq!(format_absolute_time(i64::MAX, UtcOffset::UTC), "--");

    assert_eq!(format_count(0), "0");
    assert_eq!(format_count(999), "999");
    assert_eq!(format_count(1_000), "1,000");
    assert_eq!(format_count(1_234_567), "1,234,567");
}

#[test]
fn next_relative_bucket_boundary_handles_all_age_buckets_and_future_timestamps() {
    let ts = 1_750_000_000_000_i64;
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, ts - 5_000),
        Some(ts + MILLIS_PER_SECOND)
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, ts + 500),
        Some(ts + MILLIS_PER_SECOND)
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, ts + 59_500),
        Some(ts + MILLIS_PER_MINUTE)
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, ts + 65_000),
        Some(ts + 2 * MILLIS_PER_MINUTE)
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, ts + 3_605_000),
        Some(ts + 2 * MILLIS_PER_HOUR)
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, ts + MILLIS_PER_DAY),
        None
    );
}
