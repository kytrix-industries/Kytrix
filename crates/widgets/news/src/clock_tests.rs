use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use proptest::prelude::*;
use time::{Date, Month, UtcOffset};

use super::clock::*;

fn tr(locale: Locale) -> Translate {
    Translate::new(embedded(), locale)
}

fn ts_utc(year: i32, month: u8, day: u8, hour: u8, min: u8, sec: u8) -> UnixMillis {
    let m = Month::try_from(month).expect("month");
    let dt = Date::from_calendar_date(year, m, day)
        .expect("date")
        .with_hms(hour, min, sec)
        .expect("hms")
        .assume_utc();
    let ms = i64::try_from(dt.unix_timestamp_nanos() / 1_000_000).expect("ms");
    UnixMillis::new(ms).expect("unix millis")
}

#[test]
fn manual_and_system_clocks_work_deterministically() {
    let t0 = UnixMillis::new(1_750_000_000_000).expect("ts");
    let clock = ManualNewsClock::new(t0);
    assert_eq!(clock.now_ms(), t0);

    let t1 = clock.advance_ms(2_500);
    assert_eq!(t1.as_i64(), 1_750_000_002_500);
    assert_eq!(clock.now_ms(), t1);

    let t2 = UnixMillis::new(1_760_000_000_000).expect("ts");
    clock.set_ms(t2);
    assert_eq!(clock.now_ms(), t2);

    let clock2 = ManualNewsClock::from_i64(-100);
    assert_eq!(clock2.now_ms(), UnixMillis::ZERO);

    let sys = SystemNewsClock;
    assert!(sys.now_ms().as_i64() > 0);
}

#[test]
fn local_date_day_headers_and_timestamps_match_economic_calendar_format() {
    let ts = ts_utc(2026, 12, 20, 22, 15, 30);
    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("offset");
    let (local_date, h, m, s) = local_date_and_hms(ts, utc_plus_8);
    assert_eq!(local_date, (2026, 12, 21));
    assert_eq!((h, m, s), (6, 15, 30));

    let tr_en = tr(Locale::En);
    let tr_zh = tr(Locale::ZhCn);
    assert_eq!(
        format_day_header((2026, 12, 21), (2026, 12, 21), 12, &tr_en),
        "Today · Monday, December 21, 2026 (12)"
    );
    assert_eq!(
        format_day_header((2026, 12, 20), (2026, 12, 21), 8, &tr_en),
        "Yesterday · Sunday, December 20, 2026 (8)"
    );
    assert_eq!(
        format_day_header((2026, 12, 19), (2026, 12, 21), 5, &tr_en),
        "Saturday, December 19, 2026 (5)"
    );
    assert_eq!(
        format_day_header((2026, 12, 21), (2026, 12, 21), 12, &tr_zh),
        "今天 · 2026年12月21日 星期一 (12)"
    );
    assert_eq!(
        format_day_header((2026, 12, 20), (2026, 12, 21), 8, &tr_zh),
        "昨天 · 2026年12月20日 星期日 (8)"
    );
    assert_eq!(
        format_day_header((2026, 12, 19), (2026, 12, 21), 5, &tr_zh),
        "2026年12月19日 星期六 (5)"
    );

    assert_eq!(
        format_full_timestamp(ts, utc_plus_8),
        "2026-12-21 06:15:30 UTC+8"
    );
    let utc_minus_5 = UtcOffset::from_hms(-5, 0, 0).expect("offset");
    assert_eq!(
        format_full_timestamp(ts, utc_minus_5),
        "2026-12-20 17:15:30 UTC-5"
    );
    let utc_plus_530 = UtcOffset::from_hms(5, 30, 0).expect("offset");
    assert_eq!(
        format_full_timestamp(ts, utc_plus_530),
        "2026-12-21 03:45:30 UTC+5:30"
    );
}

#[test]
fn smart_time_relative_age_and_bucket_boundaries_align_precisely() {
    let tr_en = tr(Locale::En);
    let tr_zh = tr(Locale::ZhCn);
    let ts = ts_utc(2026, 5, 14, 10, 0, 5);

    let now_5s = ts.checked_add_ms(5_000).expect("ts");
    assert_eq!(format_relative_age(ts, now_5s, &tr_en), "just now");
    assert_eq!(format_relative_age(ts, now_5s, &tr_zh), "刚刚");
    assert_eq!(
        format_smart_time(ts, now_5s, UtcOffset::UTC, &tr_en),
        "10:00:05 · just now"
    );
    assert_eq!(
        format_smart_time(ts, now_5s, UtcOffset::UTC, &tr_zh),
        "10:00:05 · 刚刚"
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, now_5s),
        Some(ts.as_i64() + 10_000)
    );

    let now_10s = ts.checked_add_ms(10_000).expect("ts");
    assert_eq!(format_relative_age(ts, now_10s, &tr_en), "10s ago");
    assert_eq!(format_relative_age(ts, now_10s, &tr_zh), "10秒前");
    assert_eq!(
        format_smart_time(ts, now_10s, UtcOffset::UTC, &tr_en),
        "10:00:05 · 10s ago"
    );
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, now_10s),
        Some(ts.as_i64() + 11_000)
    );

    let now_3m = ts.checked_add_ms(195_000).expect("ts");
    assert_eq!(format_relative_age(ts, now_3m, &tr_en), "3m ago");
    assert_eq!(format_relative_age(ts, now_3m, &tr_zh), "3分前");
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, now_3m),
        Some(ts.as_i64() + 240_000)
    );

    let now_2h = ts.checked_add_ms(2 * MILLIS_PER_HOUR + 500).expect("ts");
    assert_eq!(format_relative_age(ts, now_2h, &tr_en), "2h ago");
    assert_eq!(format_relative_age(ts, now_2h, &tr_zh), "2小时前");
    assert_eq!(
        next_relative_bucket_boundary_ms(ts, now_2h),
        Some(ts.as_i64() + 3 * MILLIS_PER_HOUR)
    );

    let now_2d = ts.checked_add_ms(2 * MILLIS_PER_DAY).expect("ts");
    assert_eq!(format_relative_age(ts, now_2d, &tr_en), "2d ago");
    assert_eq!(format_relative_age(ts, now_2d, &tr_zh), "2天前");
    assert_eq!(
        format_smart_time(ts, now_2d, UtcOffset::UTC, &tr_en),
        "05-14 10:00:05"
    );
    assert_eq!(next_relative_bucket_boundary_ms(ts, now_2d), None);
}

proptest! {
    #[test]
    fn prop_next_bucket_boundary_strictly_changes_relative_string(
        ts_ms in 1_000_000_000_000_i64..2_000_000_000_000_i64,
        elapsed_ms in 0_i64..MILLIS_PER_DAY
    ) {
        let tr_en = tr(Locale::En);
        let ts = UnixMillis::new(ts_ms).expect("ts");
        let now = UnixMillis::new(ts_ms + elapsed_ms).expect("now");
        let boundary = next_relative_bucket_boundary_ms(ts, now).expect("within 24h");
        prop_assert!(boundary > now.as_i64());
        let before = format_relative_age(ts, now, &tr_en);
        let at_boundary = format_relative_age(ts, UnixMillis::new(boundary).expect("b"), &tr_en);
        prop_assert_ne!(before, at_boundary);
    }
}
