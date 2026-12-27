use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::domains::{
    AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent, CalendarEventMetrics,
    CalendarImportance, CalendarMetricValue, CalendarPolarity, OptFiniteF64, SecondOfDay,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;

use super::format::*;

fn test_translate(locale: Locale) -> Translate {
    Translate::new(embedded(), locale)
}

#[test]
fn category_importance_and_day_headers_resolve_in_en_and_zh() {
    for locale in Locale::ALL {
        let tr = test_translate(locale);
        for cat in CalendarCategory::ALL {
            assert!(!localized_category(cat, &tr).is_empty());
        }
        for imp in [
            CalendarImportance::High,
            CalendarImportance::Medium,
            CalendarImportance::Low,
            CalendarImportance::Unspecified,
        ] {
            assert!(!localized_importance(imp, &tr).is_empty());
        }
        let today = CalendarDate {
            year: 2026,
            month: 5,
            day: 14,
        };
        let header_today = format_day_header(today, today, 4, &tr);
        assert!(header_today.contains("(4)"));
        let header_yest = format_day_header(
            CalendarDate {
                year: 2026,
                month: 5,
                day: 13,
            },
            today,
            2,
            &tr,
        );
        assert!(header_yest.contains("(2)"));
        assert_ne!(header_today, header_yest);
    }
    let tr_en = test_translate(Locale::En);
    assert_eq!(localized_country_name("us", &tr_en), "United States");
    assert_eq!(localized_country_name("ZZ", &tr_en), "ZZ");
}

#[test]
fn surprise_revision_time_and_clipboard_formatting() {
    assert_eq!(
        format_surprise_delta(0.10000000000000009, Some("%")),
        "+0.1%"
    );
    assert_eq!(format_surprise_delta(-15.0, Some("K")), "-15K");
    assert_eq!(format_surprise_delta(25.0, Some("bps")), "+25bps");
    assert_eq!(format_surprise_delta(-0.0, Some("%")), "0%");
    assert_eq!(format_surprise_delta(1e-12, Some("%")), "0%");
    assert_eq!(format_surprise_delta(f64::NAN, Some("%")), "");

    assert_eq!(format_timezone_label(UtcOffset::UTC), "UTC");
    assert_eq!(
        format_timezone_label(UtcOffset::from_hms(8, 0, 0).expect("offset")),
        "UTC+8"
    );
    assert_eq!(
        format_timezone_label(UtcOffset::from_hms(5, 30, 0).expect("offset")),
        "UTC+5:30"
    );
    assert_eq!(
        format_timezone_label(UtcOffset::from_hms(-4, 0, 0).expect("offset")),
        "UTC-4"
    );

    let tr = test_translate(Locale::En);
    assert_eq!(format_hhmm(Some((9, 5)), &tr), "09:05");
    assert_eq!(format_hhmm(None, &tr), "All day");
    assert_eq!(format_utc_hhmm(Some(13 * 3_600 + 30 * 60), &tr), "13:30");

    let initial = CalendarMetricValue {
        display: SmolStr::new_static("180K"),
        numeric: OptFiniteF64::some(180.0).expect("finite"),
        unit: Some(SmolStr::new_static("K")),
    };
    let revised = CalendarMetricValue {
        display: SmolStr::new_static("195K"),
        numeric: OptFiniteF64::some(195.0).expect("finite"),
        unit: Some(SmolStr::new_static("K")),
    };
    assert_eq!(format_revision_diff(&initial, &revised), "180K -> 195K");
    assert_eq!(format_revised_from(&initial, &tr), "Revised from 180K");

    let event = CalendarEvent {
        event_id: SmolStr::new_static("us_nfp_2026_05"),
        series_id: Some(SmolStr::new_static("us_nfp")),
        date: CalendarDate {
            year: 2026,
            month: 5,
            day: 1,
        },
        seconds_of_day: SecondOfDay::new(12 * 3_600 + 30 * 60),
        country_code: AsciiCode16::new_static("US"),
        currency: Some(AsciiCode8::new_static("USD")),
        category: CalendarCategory::Employment,
        name: SmolStr::new_static("Non-Farm Payrolls"),
        importance: CalendarImportance::High,
        reference: Some(SmolStr::new_static("Apr")),
        metrics: CalendarEventMetrics {
            actual: Some(CalendarMetricValue {
                display: SmolStr::new_static("210K"),
                numeric: OptFiniteF64::some(210.0).expect("finite"),
                unit: Some(SmolStr::new_static("K")),
            }),
            forecast: Some(CalendarMetricValue {
                display: SmolStr::new_static("190K"),
                numeric: OptFiniteF64::some(190.0).expect("finite"),
                unit: Some(SmolStr::new_static("K")),
            }),
            previous: Some(revised),
            revised_previous: Some(initial),
        },
        polarity: CalendarPolarity::HigherIsStronger,
    };
    let summary = format_clipboard_summary(&event, UtcOffset::UTC, Some("+20K"), &tr);
    assert!(summary.contains("[US] Non-Farm Payrolls (Apr)"));
    assert!(summary.contains("Actual: 210K"));
    assert!(summary.contains("Surprise: +20K"));
    assert!(summary.contains("Revised from 180K"));
}

#[test]
fn unified_datetime_and_custom_date_range_formatting_in_en_and_zh() {
    let tr_en = test_translate(Locale::En);
    let tr_zh = test_translate(Locale::ZhCn);
    let date = CalendarDate {
        year: 2026,
        month: 12,
        day: 15,
    };
    let timed = Some(18 * 3_600 + 30 * 60);

    assert_eq!(format_utc_datetime(date, timed, &tr_en), "2026-12-15 18:30");
    assert_eq!(format_utc_datetime(date, timed, &tr_zh), "2026-12-15 18:30");
    assert_eq!(
        format_utc_datetime(date, None, &tr_en),
        "2026-12-15 All day"
    );
    assert_eq!(format_utc_datetime(date, None, &tr_zh), "2026-12-15 全天");
    assert_eq!(
        format_utc_datetime(date, Some(86_400), &tr_en),
        "2026-12-15 All day"
    );

    let utc_plus_8 = UtcOffset::from_hms(8, 0, 0).expect("utc+8");
    let utc_minus_5 = UtcOffset::from_hms(-5, 0, 0).expect("utc-5");
    assert_eq!(
        format_local_datetime(date, timed, utc_plus_8, &tr_en),
        "2026-12-16 02:30 UTC+8"
    );
    assert_eq!(
        format_local_datetime(date, timed, utc_minus_5, &tr_zh),
        "2026-12-15 13:30 UTC-5"
    );
    assert_eq!(
        format_local_datetime(date, timed, UtcOffset::UTC, &tr_en),
        "2026-12-15 18:30 UTC"
    );
    assert_eq!(
        format_local_datetime(date, None, utc_plus_8, &tr_en),
        "2026-12-15 All day"
    );
    assert_eq!(
        format_local_datetime(date, None, utc_plus_8, &tr_zh),
        "2026-12-15 全天"
    );

    let from = CalendarDate {
        year: 2026,
        month: 12,
        day: 1,
    };
    let to = CalendarDate {
        year: 2026,
        month: 12,
        day: 31,
    };
    assert_eq!(
        format_custom_date_range(from, to, &tr_en),
        "2026-12-01 To 2026-12-31"
    );
    assert_eq!(
        format_custom_date_range(from, to, &tr_zh),
        "2026-12-01 至 2026-12-31"
    );
}

proptest! {
    #[test]
    fn prop_format_surprise_delta_never_emits_negative_zero(
        delta in -1_000_000.0_f64..1_000_000.0_f64,
        unit in prop::option::of(prop_oneof!["%", "K", "M", "bps"])
    ) {
        let out = format_surprise_delta(delta, unit.as_deref());
        prop_assert!(!out.starts_with("-0") || out.starts_with("-0."));
        if let Some(u) = unit {
            prop_assert!(out.ends_with(&u));
        }
    }
}
