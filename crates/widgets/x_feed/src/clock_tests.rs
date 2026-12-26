use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use time::UtcOffset;

use crate::clock::{
    MILLIS_PER_DAY, ManualXFeedClock, SystemXFeedClock, XFeedClock, format_day_header,
    format_day_mon_local, format_full_timestamp, format_hms_local, format_iso_date_local,
    local_date_of, local_today, yesterday_of,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

#[test]
fn manual_clock_tracks_set_and_advance() {
    let clock = ManualXFeedClock::from_i64(1_700_000_000_000);
    assert_eq!(clock.now_ms(), ts(1_700_000_000_000));
    clock.set_ms(ts(1_700_000_010_000));
    assert_eq!(clock.now_ms(), ts(1_700_000_010_000));
    let next = clock.advance_ms(5_000);
    assert_eq!(next, ts(1_700_000_015_000));
    assert_eq!(clock.now_ms(), ts(1_700_000_015_000));
    assert!(SystemXFeedClock.now_ms().as_i64() > 0);
}

#[test]
fn timezone_date_hms_and_day_mon_format_correctly() {
    let utc = UtcOffset::UTC;
    let plus8 = UtcOffset::from_hms(8, 0, 0).expect("utc+8");
    let minus5 = UtcOffset::from_hms(-5, 30, 0).expect("utc-5:30");

    let dec19_utc = ts(1_766_137_267_000);
    assert_eq!(local_date_of(dec19_utc, utc), (2025, 12, 19));
    assert_eq!(local_today(dec19_utc, utc), (2025, 12, 19));
    assert_eq!(format_hms_local(dec19_utc, utc).as_str(), "09:41:07");
    assert_eq!(format_hms_local(dec19_utc, plus8).as_str(), "17:41:07");

    let tr_en = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let tr_zh = Translate::new(i18n_locales::catalog::embedded(), Locale::ZhCn);
    assert_eq!(
        format_day_mon_local(dec19_utc, utc, &tr_en).as_str(),
        "19 Dec"
    );
    assert_eq!(
        format_day_mon_local(dec19_utc, utc, &tr_zh).as_str(),
        "12月19日"
    );

    assert_eq!(
        format_full_timestamp(dec19_utc, plus8).as_str(),
        "2025-12-19 17:41:07 UTC+8"
    );
    assert_eq!(
        format_full_timestamp(dec19_utc, minus5).as_str(),
        "2025-12-19 04:11:07 UTC-5:30"
    );
    assert_eq!(format_iso_date_local(dec19_utc, utc).as_str(), "2025-12-19");
    assert_eq!(
        format_iso_date_local(dec19_utc, plus8).as_str(),
        "2025-12-19"
    );

    let jan5_utc = ts(1_736_035_200_000);
    assert_eq!(format_iso_date_local(jan5_utc, utc).as_str(), "2025-01-05");
    assert_eq!(
        format_iso_date_local(jan5_utc, minus5).as_str(),
        "2025-01-04"
    );
}

#[test]
fn day_headers_localize_today_yesterday_and_older_dates() {
    let tr_en = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let tr_zh = Translate::new(i18n_locales::catalog::embedded(), Locale::ZhCn);

    let today = (2025, 12, 19);
    let yesterday = yesterday_of(today).expect("yesterday");
    assert_eq!(yesterday, (2025, 12, 18));
    let older = (2025, 12, 16);

    let en_today = format_day_header(today, today, 12, &tr_en);
    assert!(en_today.starts_with("Today · "));
    assert!(en_today.ends_with("(12)"));

    let en_yest = format_day_header(yesterday, today, 4, &tr_en);
    assert!(en_yest.starts_with("Yesterday · "));
    assert!(en_yest.ends_with("(4)"));

    let en_older = format_day_header(older, today, 2, &tr_en);
    assert!(!en_older.contains("Today"));
    assert!(!en_older.contains("Yesterday"));
    assert!(en_older.contains("December 16, 2025"));

    let zh_today = format_day_header(today, today, 9, &tr_zh);
    assert!(zh_today.starts_with("今天 · "));
    assert!(zh_today.contains("2025年12月19日"));
    assert!(zh_today.ends_with("(9)"));

    let tz_cross = ts(1_766_181_600_000);
    let plus8 = UtcOffset::from_hms(8, 0, 0).expect("utc+8");
    assert_eq!(local_date_of(tz_cross, UtcOffset::UTC), (2025, 12, 19));
    assert_eq!(local_date_of(tz_cross, plus8), (2025, 12, 20));
    assert_eq!(
        local_date_of(ts(tz_cross.as_i64() - MILLIS_PER_DAY), UtcOffset::UTC),
        (2025, 12, 18)
    );
}
