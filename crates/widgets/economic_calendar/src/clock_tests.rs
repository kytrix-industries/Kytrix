use data_core::time::UnixMillis;
use kytrix_model::domains::CalendarDate;
use proptest::prelude::*;
use time::UtcOffset;

use super::clock::*;
use crate::config::DateRangePreset;

#[test]
fn manual_clock_sets_and_advances_deterministically() {
    let start = UnixMillis::new(1_750_000_000_000).expect("ts");
    let clock = ManualCalendarClock::new(start);
    assert_eq!(clock.now_ms(), start);
    let after = clock.advance_ms(60_000);
    assert_eq!(after.as_i64(), 1_750_000_060_000);
    clock.set_i64(1_760_000_000_000);
    assert_eq!(clock.now_ms().as_i64(), 1_760_000_000_000);

    let sys = SystemCalendarClock;
    assert!(sys.now_ms().as_i64() > 0);
}

#[test]
fn timezone_offset_shifts_dates_across_midnight_and_preserves_all_day() {
    let date = CalendarDate {
        year: 2026,
        month: 3,
        day: 15,
    };
    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("utc+8");
    let utc_minus_5 = UtcOffset::from_hms(-5, 0, 0).expect("utc-5");

    let (d_plus, t_plus) = local_date_and_hhmm(date, Some(18 * 3_600 + 30 * 60), utc_plus_8);
    assert_eq!(
        d_plus,
        CalendarDate {
            year: 2026,
            month: 3,
            day: 16
        }
    );
    assert_eq!(t_plus, Some((2, 30)));

    let (d_minus, t_minus) = local_date_and_hhmm(date, Some(2 * 3_600 + 15 * 60), utc_minus_5);
    assert_eq!(
        d_minus,
        CalendarDate {
            year: 2026,
            month: 3,
            day: 14
        }
    );
    assert_eq!(t_minus, Some((21, 15)));

    let (all_day_plus, hhmm_plus) = local_date_and_hhmm(date, None, utc_plus_8);
    assert_eq!(all_day_plus, date);
    assert_eq!(hhmm_plus, None);

    let mid_day_ms = event_utc_ms(date, Some(12 * 3_600)).expect("midday");
    let mid_day = UnixMillis::new(mid_day_ms).expect("ts");
    assert!(!is_event_past(date, None, mid_day, UtcOffset::UTC));
    assert!(is_event_past(
        date,
        Some(10 * 3_600),
        mid_day,
        UtcOffset::UTC
    ));
    assert!(!is_event_past(
        date,
        Some(14 * 3_600),
        mid_day,
        UtcOffset::UTC
    ));
    assert!(is_event_past(
        CalendarDate {
            year: 2026,
            month: 3,
            day: 14
        },
        None,
        mid_day,
        UtcOffset::UTC
    ));
}

#[test]
fn preset_ranges_cover_expected_days() {
    let wednesday = CalendarDate {
        year: 2026,
        month: 1,
        day: 7,
    };
    assert_eq!(
        resolve_preset_range(DateRangePreset::Yesterday, wednesday),
        (
            CalendarDate {
                year: 2026,
                month: 1,
                day: 6
            },
            CalendarDate {
                year: 2026,
                month: 1,
                day: 6
            }
        )
    );
    assert_eq!(
        resolve_preset_range(DateRangePreset::Today, wednesday),
        (wednesday, wednesday)
    );
    assert_eq!(
        resolve_preset_range(DateRangePreset::Tomorrow, wednesday),
        (
            CalendarDate {
                year: 2026,
                month: 1,
                day: 8
            },
            CalendarDate {
                year: 2026,
                month: 1,
                day: 8
            }
        )
    );
    let this_week = resolve_preset_range(DateRangePreset::ThisWeek, wednesday);
    assert_eq!(
        this_week,
        (
            CalendarDate {
                year: 2026,
                month: 1,
                day: 5
            },
            CalendarDate {
                year: 2026,
                month: 1,
                day: 11
            }
        )
    );
    let next_week = resolve_preset_range(DateRangePreset::NextWeek, wednesday);
    assert_eq!(
        next_week,
        (
            CalendarDate {
                year: 2026,
                month: 1,
                day: 12
            },
            CalendarDate {
                year: 2026,
                month: 1,
                day: 18
            }
        )
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2026,
                month: 12,
                day: 15,
            }
        ),
        (
            CalendarDate {
                year: 2027,
                month: 1,
                day: 1,
            },
            CalendarDate {
                year: 2027,
                month: 1,
                day: 31,
            }
        )
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2028,
                month: 1,
                day: 31,
            }
        ),
        (
            CalendarDate {
                year: 2028,
                month: 2,
                day: 1,
            },
            CalendarDate {
                year: 2028,
                month: 2,
                day: 29,
            }
        )
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2026,
                month: 1,
                day: 31,
            }
        ),
        (
            CalendarDate {
                year: 2026,
                month: 2,
                day: 1,
            },
            CalendarDate {
                year: 2026,
                month: 2,
                day: 28,
            }
        )
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2026,
                month: 3,
                day: 31,
            }
        ),
        (
            CalendarDate {
                year: 2026,
                month: 4,
                day: 1,
            },
            CalendarDate {
                year: 2026,
                month: 4,
                day: 30,
            }
        )
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2026,
                month: 4,
                day: 15,
            }
        ),
        (
            CalendarDate {
                year: 2026,
                month: 5,
                day: 1,
            },
            CalendarDate {
                year: 2026,
                month: 5,
                day: 31,
            }
        )
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2100,
                month: 12,
                day: 1,
            }
        ),
        (MAX_CALENDAR_DATE, MAX_CALENDAR_DATE)
    );
    assert_eq!(
        resolve_preset_range(
            DateRangePreset::NextMonth,
            CalendarDate {
                year: 2100,
                month: 11,
                day: 15,
            }
        ),
        (
            CalendarDate {
                year: 2100,
                month: 12,
                day: 1,
            },
            MAX_CALENDAR_DATE
        )
    );
}

#[test]
fn countdown_and_imminent_formatting_handles_boundaries() {
    assert_eq!(format_countdown_hms(0), "00:00:00");
    assert_eq!(format_countdown_hms(-500), "00:00:00");
    assert_eq!(format_countdown_hms(45_000), "00:00:45");
    assert_eq!(format_countdown_hms(14 * 60_000 + 22_000), "00:14:22");
    assert_eq!(format_countdown_hms(105 * 3_600_000 + 5_000), "105:00:05");

    assert_eq!(format_imminent_badge(0), None);
    assert_eq!(format_imminent_badge(45_000).as_deref(), Some("45s"));
    assert_eq!(format_imminent_badge(12 * 60_000).as_deref(), Some("12m"));
    assert_eq!(format_imminent_badge(3_600_000), None);

    assert_eq!(format_elapsed_duration(25_000), "25s");
    assert_eq!(format_elapsed_duration(900_000), "15m");
    assert_eq!(format_elapsed_duration(7_200_000), "2h");
    assert_eq!(format_elapsed_duration(172_800_000), "2d");

    let parsed = parse_calendar_date("2024-02-29").expect("leap day");
    assert_eq!(format_calendar_date(parsed), "2024-02-29");
    assert!(parse_calendar_date("2025-02-29").is_none());
    assert!(parse_calendar_date("not-a-date").is_none());
}

proptest! {
    #[test]
    fn prop_preset_ranges_are_always_valid_and_ordered(
        epoch_days in 0_i64..45_000,
        preset_idx in 0_usize..6
    ) {
        let base = add_days_clamped(MIN_CALENDAR_DATE, epoch_days);
        let preset = DateRangePreset::ALL[preset_idx];
        let (from, to) = resolve_preset_range(preset, base);
        prop_assert!(from.is_valid());
        prop_assert!(to.is_valid());
        prop_assert!(from <= to);
    }

    #[test]
    fn prop_local_conversion_preserves_valid_date_and_hhmm_bounds(
        epoch_days in 1_i64..45_000,
        secs in 0_u32..86_400,
        offset_hours in -12_i8..=14
    ) {
        let date = add_days_clamped(MIN_CALENDAR_DATE, epoch_days);
        let zone = UtcOffset::from_hms(offset_hours, 0, 0).expect("offset");
        let (local_date, hhmm) = local_date_and_hhmm(date, Some(secs), zone);
        prop_assert!(local_date.is_valid());
        let (h, m) = hhmm.expect("timed");
        prop_assert!(h < 24);
        prop_assert!(m < 60);
    }
}
