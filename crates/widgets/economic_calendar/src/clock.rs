use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;
use kytrix_model::domains::CalendarDate;
use smol_str::{SmolStr, format_smolstr};
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset, Weekday};

use crate::config::DateRangePreset;

pub const SECONDS_PER_DAY: u32 = 86_400;
pub const MILLIS_PER_DAY: i64 = 86_400_000;
pub const IMMINENT_WINDOW_MS: i64 = 3_600_000;
pub const MIN_CALENDAR_DATE: CalendarDate = CalendarDate {
    year: 1970,
    month: 1,
    day: 1,
};
pub const MAX_CALENDAR_DATE: CalendarDate = CalendarDate {
    year: 2100,
    month: 12,
    day: 31,
};

pub trait CalendarClock: Send + Sync {
    fn now_ms(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemCalendarClock;

impl CalendarClock for SystemCalendarClock {
    fn now_ms(&self) -> UnixMillis {
        UnixMillis::now()
    }
}

#[derive(Debug)]
pub struct ManualCalendarClock {
    now_ms: AtomicI64,
}

impl ManualCalendarClock {
    pub fn new(initial: UnixMillis) -> Self {
        Self {
            now_ms: AtomicI64::new(initial.as_i64()),
        }
    }

    pub fn from_i64(initial_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(initial_ms.max(0)),
        }
    }

    pub fn set(&self, next: UnixMillis) {
        self.now_ms.store(next.as_i64(), Ordering::Release);
    }

    pub fn set_i64(&self, next_ms: i64) {
        self.now_ms.store(next_ms.max(0), Ordering::Release);
    }

    pub fn advance_ms(&self, delta_ms: i64) -> UnixMillis {
        let mut current = self.now_ms.load(Ordering::Acquire);
        loop {
            let next = current.saturating_add(delta_ms).max(0);
            match self.now_ms.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return UnixMillis::new(next).unwrap_or(UnixMillis::ZERO),
                Err(actual) => current = actual,
            }
        }
    }
}

impl CalendarClock for ManualCalendarClock {
    fn now_ms(&self) -> UnixMillis {
        let raw = self.now_ms.load(Ordering::Acquire).max(0);
        UnixMillis::new(raw).unwrap_or(UnixMillis::ZERO)
    }
}

pub fn calendar_date_to_time_date(date: CalendarDate) -> Option<Date> {
    if !date.is_valid() {
        return None;
    }
    let month = Month::try_from(date.month).ok()?;
    Date::from_calendar_date(i32::from(date.year), month, date.day).ok()
}

pub fn time_date_to_calendar_date(date: Date) -> Option<CalendarDate> {
    let year = i16::try_from(date.year()).ok()?;
    let candidate = CalendarDate {
        year,
        month: date.month() as u8,
        day: date.day(),
    };
    candidate.is_valid().then_some(candidate)
}

pub fn add_days(date: CalendarDate, days: i64) -> Option<CalendarDate> {
    let time_date = calendar_date_to_time_date(date)?;
    let shifted = time_date.checked_add(Duration::days(days))?;
    time_date_to_calendar_date(shifted)
}

pub fn add_days_clamped(date: CalendarDate, days: i64) -> CalendarDate {
    if let Some(shifted) = add_days(date, days) {
        return shifted;
    }
    if days < 0 {
        MIN_CALENDAR_DATE
    } else {
        MAX_CALENDAR_DATE
    }
}

pub fn calendar_weekday(date: CalendarDate) -> Option<Weekday> {
    calendar_date_to_time_date(date).map(Date::weekday)
}

pub fn event_utc_ms(date: CalendarDate, seconds_of_day: Option<u32>) -> Option<i64> {
    let time_date = calendar_date_to_time_date(date)?;
    let secs = match seconds_of_day {
        Some(s) if s < SECONDS_PER_DAY => i64::from(s),
        Some(_) => return None,
        None => 0,
    };
    let midnight_s = time_date.midnight().assume_utc().unix_timestamp();
    Some(midnight_s * 1_000 + secs * 1_000)
}

pub fn local_date_and_hhmm(
    utc_date: CalendarDate,
    seconds_of_day: Option<u32>,
    zone: UtcOffset,
) -> (CalendarDate, Option<(u8, u8)>) {
    let Some(secs) = seconds_of_day else {
        return (utc_date, None);
    };
    let Some(utc_ms) = event_utc_ms(utc_date, Some(secs)) else {
        return (utc_date, None);
    };
    let Some(local_dt) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(utc_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
    else {
        let hour = (secs / 3_600) as u8;
        let minute = ((secs % 3_600) / 60) as u8;
        return (utc_date, Some((hour, minute)));
    };
    let local_date = time_date_to_calendar_date(local_dt.date()).unwrap_or(utc_date);
    (local_date, Some((local_dt.hour(), local_dt.minute())))
}

pub fn local_today(now_ms: UnixMillis, zone: UtcOffset) -> CalendarDate {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms.as_i64()) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
        .and_then(|dt| time_date_to_calendar_date(dt.date()))
        .unwrap_or_default()
}

pub fn is_event_past(
    utc_date: CalendarDate,
    seconds_of_day: Option<u32>,
    now_ms: UnixMillis,
    zone: UtcOffset,
) -> bool {
    if seconds_of_day.is_none() {
        return utc_date < local_today(now_ms, zone);
    }
    event_utc_ms(utc_date, seconds_of_day).is_some_and(|at_ms| at_ms <= now_ms.as_i64())
}

pub fn resolve_preset_range(
    preset: DateRangePreset,
    today: CalendarDate,
) -> (CalendarDate, CalendarDate) {
    match preset {
        DateRangePreset::Yesterday => {
            let d = add_days_clamped(today, -1);
            (d, d)
        }
        DateRangePreset::Today => (today, today),
        DateRangePreset::Tomorrow => {
            let d = add_days_clamped(today, 1);
            (d, d)
        }
        DateRangePreset::ThisWeek => {
            let offset_from_monday =
                calendar_weekday(today).map_or(0, |wd| i64::from(wd.number_days_from_monday()));
            let monday = add_days_clamped(today, -offset_from_monday);
            let sunday = add_days_clamped(monday, 6);
            (monday, sunday)
        }
        DateRangePreset::NextWeek => {
            let offset_from_monday =
                calendar_weekday(today).map_or(0, |wd| i64::from(wd.number_days_from_monday()));
            let this_monday = add_days_clamped(today, -offset_from_monday);
            let next_monday = add_days_clamped(this_monday, 7);
            let next_sunday = add_days_clamped(next_monday, 6);
            (next_monday, next_sunday)
        }
        DateRangePreset::NextMonth => {
            let (ny, nm) = if today.month == 12 {
                (today.year.saturating_add(1), 1u8)
            } else {
                (today.year, today.month + 1)
            };
            let first = CalendarDate {
                year: ny,
                month: nm,
                day: 1,
            };
            if !first.is_valid() || first > MAX_CALENDAR_DATE {
                return (MAX_CALENDAR_DATE, MAX_CALENDAR_DATE);
            }
            let last_day = Month::try_from(nm)
                .unwrap_or(Month::January)
                .length(i32::from(ny));
            let last = CalendarDate {
                year: ny,
                month: nm,
                day: last_day,
            }
            .min(MAX_CALENDAR_DATE);
            (first, last)
        }
    }
}

pub fn format_countdown_hms(remaining_ms: i64) -> SmolStr {
    let total_secs = (remaining_ms.max(0) + 999) / 1_000;
    let clamped = if remaining_ms <= 0 { 0 } else { total_secs };
    let hours = clamped / 3_600;
    let minutes = (clamped % 3_600) / 60;
    let seconds = clamped % 60;
    if hours < 100 {
        let h = hours as u8;
        let m = minutes as u8;
        let s = seconds as u8;
        let buf = [
            b'0' + (h / 10),
            b'0' + (h % 10),
            b':',
            b'0' + (m / 10),
            b'0' + (m % 10),
            b':',
            b'0' + (s / 10),
            b'0' + (s % 10),
        ];
        SmolStr::new(std::str::from_utf8(&buf).expect("ascii hh:mm:ss"))
    } else {
        format_smolstr!("{hours}:{minutes:02}:{seconds:02}")
    }
}

pub fn format_imminent_badge(remaining_ms: i64) -> Option<SmolStr> {
    if remaining_ms <= 0 || remaining_ms >= IMMINENT_WINDOW_MS {
        return None;
    }
    if remaining_ms < 60_000 {
        let secs = ((remaining_ms + 999) / 1_000).clamp(1, 59);
        Some(format_smolstr!("{secs}s"))
    } else {
        let mins = (remaining_ms / 60_000).clamp(1, 59);
        Some(format_smolstr!("{mins}m"))
    }
}

pub fn format_elapsed_duration(elapsed_ms: i64) -> SmolStr {
    let secs = (elapsed_ms.max(0) / 1_000).max(1);
    if secs < 60 {
        return format_smolstr!("{secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format_smolstr!("{mins}m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format_smolstr!("{hours}h");
    }
    let days = hours / 24;
    format_smolstr!("{days}d")
}

pub fn parse_calendar_date(raw: &str) -> Option<CalendarDate> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i16 = trimmed[0..4].parse().ok()?;
    let month: u8 = trimmed[5..7].parse().ok()?;
    let day: u8 = trimmed[8..10].parse().ok()?;
    let date = CalendarDate { year, month, day };
    date.is_valid().then_some(date)
}

pub fn format_calendar_date(date: CalendarDate) -> SmolStr {
    format_smolstr!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}
