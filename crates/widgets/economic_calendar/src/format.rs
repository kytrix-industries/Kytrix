use i18n::{t, translate::Translate};
use kytrix_model::domains::{
    CalendarCategory, CalendarDate, CalendarEvent, CalendarImportance, CalendarMetricValue,
};
use smol_str::{SmolStr, format_smolstr};
use time::{Month, UtcOffset, Weekday};

use crate::{
    clock::{
        calendar_weekday, format_calendar_date, format_countdown_hms, format_elapsed_duration,
        local_date_and_hhmm,
    },
    countries::country_i18n_key,
};

pub const fn category_label_key(category: CalendarCategory) -> &'static str {
    match category {
        CalendarCategory::Unspecified => "widget.economic_calendar.category_level.unspecified",
        CalendarCategory::CentralBank => "widget.economic_calendar.category_level.central_bank",
        CalendarCategory::Inflation => "widget.economic_calendar.category_level.inflation",
        CalendarCategory::Employment => "widget.economic_calendar.category_level.employment",
        CalendarCategory::Growth => "widget.economic_calendar.category_level.growth",
        CalendarCategory::Manufacturing => "widget.economic_calendar.category_level.manufacturing",
        CalendarCategory::Consumer => "widget.economic_calendar.category_level.consumer",
        CalendarCategory::Trade => "widget.economic_calendar.category_level.trade",
        CalendarCategory::Housing => "widget.economic_calendar.category_level.housing",
        CalendarCategory::Bonds => "widget.economic_calendar.category_level.bonds",
        CalendarCategory::Confidence => "widget.economic_calendar.category_level.confidence",
        CalendarCategory::Speech => "widget.economic_calendar.category_level.speech",
        CalendarCategory::Holiday => "widget.economic_calendar.category_level.holiday",
        CalendarCategory::Other => "widget.economic_calendar.category_level.other",
    }
}

pub fn localized_category(category: CalendarCategory, translate: &Translate) -> SmolStr {
    translate.text(category_label_key(category))
}

pub const fn importance_label_key(importance: CalendarImportance) -> &'static str {
    match importance {
        CalendarImportance::High => "widget.economic_calendar.importance_level.high",
        CalendarImportance::Medium => "widget.economic_calendar.importance_level.medium",
        CalendarImportance::Low => "widget.economic_calendar.importance_level.low",
        CalendarImportance::Unspecified => "widget.economic_calendar.importance_level.unspecified",
    }
}

pub fn localized_importance(importance: CalendarImportance, translate: &Translate) -> SmolStr {
    translate.text(importance_label_key(importance))
}

pub fn localized_country_name(code: &str, translate: &Translate) -> SmolStr {
    match country_i18n_key(code) {
        Some(key) => translate.text(key),
        None => SmolStr::new(code.trim().to_ascii_uppercase()),
    }
}

pub const fn month_key(month: u8) -> &'static str {
    match month {
        1 => "widget.economic_calendar.month.january",
        2 => "widget.economic_calendar.month.february",
        3 => "widget.economic_calendar.month.march",
        4 => "widget.economic_calendar.month.april",
        5 => "widget.economic_calendar.month.may",
        6 => "widget.economic_calendar.month.june",
        7 => "widget.economic_calendar.month.july",
        8 => "widget.economic_calendar.month.august",
        9 => "widget.economic_calendar.month.september",
        10 => "widget.economic_calendar.month.october",
        11 => "widget.economic_calendar.month.november",
        12 => "widget.economic_calendar.month.december",
        _ => "widget.economic_calendar.month.january",
    }
}

pub const fn time_month_key(month: Month) -> &'static str {
    month_key(month as u8)
}

pub const fn weekday_key(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "widget.economic_calendar.weekday.monday",
        Weekday::Tuesday => "widget.economic_calendar.weekday.tuesday",
        Weekday::Wednesday => "widget.economic_calendar.weekday.wednesday",
        Weekday::Thursday => "widget.economic_calendar.weekday.thursday",
        Weekday::Friday => "widget.economic_calendar.weekday.friday",
        Weekday::Saturday => "widget.economic_calendar.weekday.saturday",
        Weekday::Sunday => "widget.economic_calendar.weekday.sunday",
    }
}

pub fn format_day_label(date: CalendarDate, today: CalendarDate, translate: &Translate) -> SmolStr {
    let base = match calendar_weekday(date) {
        Some(wd) => {
            let weekday = translate.text(weekday_key(wd));
            let month = translate.text(month_key(date.month));
            t!(
                translate,
                "widget.economic_calendar.day_label",
                weekday = weekday,
                month = month,
                day = date.day,
                year = date.year
            )
        }
        None => format_calendar_date(date),
    };
    let rel_key = match today.days_until(date) {
        Some(-1) => Some("widget.economic_calendar.yesterday"),
        Some(0) => Some("widget.economic_calendar.today"),
        Some(1) => Some("widget.economic_calendar.tomorrow"),
        _ => None,
    };
    match rel_key {
        Some(key) => {
            let rel = translate.text(key);
            format_smolstr!("{rel} · {base}")
        }
        None => base,
    }
}

pub fn format_day_header(
    date: CalendarDate,
    today: CalendarDate,
    count: u32,
    translate: &Translate,
) -> SmolStr {
    let label = format_day_label(date, today, translate);
    t!(
        translate,
        "widget.economic_calendar.day_header_count",
        date = label,
        count = count
    )
}

pub fn format_hhmm(hhmm: Option<(u8, u8)>, translate: &Translate) -> SmolStr {
    match hhmm {
        Some((h, m)) => {
            let buf = [
                b'0' + (h / 10),
                b'0' + (h % 10),
                b':',
                b'0' + (m / 10),
                b'0' + (m % 10),
            ];
            SmolStr::new(std::str::from_utf8(&buf).expect("ascii hh:mm"))
        }
        None => translate.text("widget.economic_calendar.all_day"),
    }
}

pub fn format_utc_hhmm(seconds_of_day: Option<u32>, translate: &Translate) -> SmolStr {
    match seconds_of_day {
        Some(secs) if secs < 86_400 => {
            let h = (secs / 3_600) as u8;
            let m = ((secs % 3_600) / 60) as u8;
            format_hhmm(Some((h, m)), translate)
        }
        _ => translate.text("widget.economic_calendar.all_day"),
    }
}

pub fn format_utc_datetime(
    date: CalendarDate,
    seconds_of_day: Option<u32>,
    translate: &Translate,
) -> SmolStr {
    match seconds_of_day {
        Some(secs) if secs < 86_400 => format_smolstr!(
            "{} {}",
            format_calendar_date(date),
            format_utc_hhmm(Some(secs), translate)
        ),
        _ => format_smolstr!(
            "{} {}",
            format_calendar_date(date),
            translate.text("widget.economic_calendar.all_day")
        ),
    }
}

pub fn format_local_datetime(
    date: CalendarDate,
    seconds_of_day: Option<u32>,
    zone: UtcOffset,
    translate: &Translate,
) -> SmolStr {
    let (local_d, local_hm) = local_date_and_hhmm(date, seconds_of_day, zone);
    match local_hm {
        Some((h, m)) => format_smolstr!(
            "{} {} {}",
            format_calendar_date(local_d),
            format_hhmm(Some((h, m)), translate),
            format_timezone_label(zone)
        ),
        None => format_smolstr!(
            "{} {}",
            format_calendar_date(local_d),
            format_hhmm(None, translate)
        ),
    }
}

pub fn format_custom_date_range(
    from: CalendarDate,
    to: CalendarDate,
    translate: &Translate,
) -> SmolStr {
    t!(
        translate,
        "widget.economic_calendar.date_range_to",
        from = format_calendar_date(from),
        to = format_calendar_date(to)
    )
}

pub fn format_timezone_label(zone: UtcOffset) -> SmolStr {
    let total_secs = zone.whole_seconds();
    if total_secs == 0 {
        return SmolStr::new_static("UTC");
    }
    let sign = if total_secs >= 0 { '+' } else { '-' };
    let abs_secs = total_secs.unsigned_abs();
    let hours = abs_secs / 3_600;
    let mins = (abs_secs % 3_600) / 60;
    if mins == 0 {
        format_smolstr!("UTC{sign}{hours}")
    } else {
        format_smolstr!("UTC{sign}{hours}:{mins:02}")
    }
}

pub fn format_surprise_delta(delta: f64, unit: Option<&str>) -> SmolStr {
    if !delta.is_finite() {
        return SmolStr::default();
    }
    let cleaned = if delta.abs() <= 1e-9 { 0.0 } else { delta };
    let sign = if cleaned > 0.0 {
        "+"
    } else if cleaned < 0.0 {
        "-"
    } else {
        ""
    };
    let abs = cleaned.abs();
    let raw = if abs == 0.0 {
        String::from("0")
    } else if abs < 0.0001 {
        format!("{abs:.6}")
    } else if abs >= 1_000.0 && (abs - abs.round()).abs() < 1e-6 {
        format!("{abs:.0}")
    } else {
        format!("{abs:.4}")
    };
    let trimmed = if raw.contains('.') {
        raw.trim_end_matches('0').trim_end_matches('.')
    } else {
        raw.as_str()
    };
    let unit_str = unit.map(str::trim).unwrap_or("");
    format_smolstr!("{sign}{trimmed}{unit_str}")
}

pub fn format_revised_from(initial: &CalendarMetricValue, translate: &Translate) -> SmolStr {
    t!(
        translate,
        "widget.economic_calendar.revised_from",
        initial = initial.display
    )
}

pub fn format_revision_diff(
    initial: &CalendarMetricValue,
    revised: &CalendarMetricValue,
) -> SmolStr {
    format_smolstr!("{} -> {}", initial.display, revised.display)
}

pub fn format_countdown_or_elapsed(
    at_ms: Option<i64>,
    now_ms: i64,
    translate: &Translate,
) -> SmolStr {
    let Some(at) = at_ms else {
        return translate.text("widget.economic_calendar.all_day");
    };
    let diff = at - now_ms;
    if diff > 0 {
        let hms = format_countdown_hms(diff);
        t!(
            translate,
            "widget.economic_calendar.in_countdown",
            duration = hms
        )
    } else {
        let elapsed = format_elapsed_duration(-diff);
        t!(
            translate,
            "widget.economic_calendar.elapsed_ago",
            duration = elapsed
        )
    }
}

pub fn format_clipboard_summary(
    event: &CalendarEvent,
    zone: UtcOffset,
    surprise_display: Option<&str>,
    translate: &Translate,
) -> SmolStr {
    let (local_date, local_hhmm) = local_date_and_hhmm(event.date, event.seconds_of_day, zone);
    let date_str = format_calendar_date(local_date);
    let time_str = format_hhmm(local_hhmm, translate);
    let tz_str = format_timezone_label(zone);
    let country = event.country_code.trim().to_ascii_uppercase();
    let category = localized_category(event.category, translate);
    let importance = localized_importance(event.importance, translate);

    let title = match &event.reference {
        Some(r) if !r.trim().is_empty() => format_smolstr!("{} ({})", event.name, r.trim()),
        _ => event.name.clone(),
    };
    let actual_label = translate.text("widget.economic_calendar.actual");
    let forecast_label = translate.text("widget.economic_calendar.forecast");
    let previous_label = translate.text("widget.economic_calendar.previous");
    let actual_val = event.actual.as_ref().map_or("--", |v| v.display.as_str());
    let forecast_val = event.forecast.as_ref().map_or("--", |v| v.display.as_str());
    let previous_val = event.previous.as_ref().map_or("--", |v| v.display.as_str());

    let mut metrics = format!(
        "{actual_label}: {actual_val} | {forecast_label}: {forecast_val} | {previous_label}: {previous_val}"
    );
    if let Some(surprise) = surprise_display.filter(|s| !s.is_empty()) {
        let surprise_label = translate.text("widget.economic_calendar.surprise");
        metrics.push_str(&format!(" | {surprise_label}: {surprise}"));
    }
    if let Some(initial) = event.revised_previous.as_ref() {
        let rev = format_revised_from(initial, translate);
        metrics.push_str(&format!(" ({rev})"));
    }

    format_smolstr!(
        "[{country}] {title} · {date_str} {time_str} {tz_str} · {category} · {importance}\n{metrics}"
    )
}
