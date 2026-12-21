use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;
use i18n::{t, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset, Weekday};

pub const MILLIS_PER_SECOND: i64 = 1_000;
pub const MILLIS_PER_MINUTE: i64 = 60_000;
pub const MILLIS_PER_HOUR: i64 = 3_600_000;
pub const MILLIS_PER_DAY: i64 = 86_400_000;
pub const JUST_NOW_THRESHOLD_MS: i64 = 10_000;

pub type LocalDate = (i32, u8, u8);

pub trait NewsClock: Send + Sync + 'static {
    fn now_ms(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemNewsClock;

impl NewsClock for SystemNewsClock {
    fn now_ms(&self) -> UnixMillis {
        let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
        let ms = i64::try_from(nanos / 1_000_000).unwrap_or(0);
        UnixMillis::new(ms).unwrap_or(UnixMillis::ZERO)
    }
}

#[derive(Debug)]
pub struct ManualNewsClock(AtomicI64);

impl ManualNewsClock {
    pub fn new(initial: UnixMillis) -> Self {
        Self(AtomicI64::new(initial.as_i64()))
    }

    pub fn from_i64(initial_ms: i64) -> Self {
        Self(AtomicI64::new(initial_ms.max(0)))
    }

    pub fn set_ms(&self, next: UnixMillis) {
        self.0.store(next.as_i64(), Ordering::Release);
    }

    pub fn advance_ms(&self, delta_ms: i64) -> UnixMillis {
        let mut current = self.0.load(Ordering::Acquire);
        loop {
            let next = current.saturating_add(delta_ms).max(0);
            match self
                .0
                .compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return UnixMillis::new(next).unwrap_or(UnixMillis::ZERO),
                Err(actual) => current = actual,
            }
        }
    }
}

impl NewsClock for ManualNewsClock {
    fn now_ms(&self) -> UnixMillis {
        let raw = self.0.load(Ordering::Acquire).max(0);
        UnixMillis::new(raw).unwrap_or(UnixMillis::ZERO)
    }
}

pub fn local_date_and_hms(ts: UnixMillis, offset: UtcOffset) -> (LocalDate, u8, u8, u8) {
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ts.as_i64()) * 1_000_000)
        .ok()
        .and_then(|utc| utc.checked_to_offset(offset))
        .unwrap_or_else(|| OffsetDateTime::UNIX_EPOCH.to_offset(offset));
    let date = (dt.year(), u8::from(dt.month()), dt.day());
    (date, dt.hour(), dt.minute(), dt.second())
}

pub fn local_today(now: UnixMillis, offset: UtcOffset) -> LocalDate {
    local_date_and_hms(now, offset).0
}

pub fn yesterday_of(date: LocalDate) -> Option<LocalDate> {
    let month = Month::try_from(date.1).ok()?;
    let d = Date::from_calendar_date(date.0, month, date.2).ok()?;
    let prev = d.checked_sub(Duration::days(1))?;
    Some((prev.year(), u8::from(prev.month()), prev.day()))
}

pub const fn month_key(month: u8) -> &'static str {
    match month {
        1 => "widget.news.month.january",
        2 => "widget.news.month.february",
        3 => "widget.news.month.march",
        4 => "widget.news.month.april",
        5 => "widget.news.month.may",
        6 => "widget.news.month.june",
        7 => "widget.news.month.july",
        8 => "widget.news.month.august",
        9 => "widget.news.month.september",
        10 => "widget.news.month.october",
        11 => "widget.news.month.november",
        12 => "widget.news.month.december",
        _ => "widget.news.month.january",
    }
}

pub const fn weekday_key(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "widget.news.weekday.monday",
        Weekday::Tuesday => "widget.news.weekday.tuesday",
        Weekday::Wednesday => "widget.news.weekday.wednesday",
        Weekday::Thursday => "widget.news.weekday.thursday",
        Weekday::Friday => "widget.news.weekday.friday",
        Weekday::Saturday => "widget.news.weekday.saturday",
        Weekday::Sunday => "widget.news.weekday.sunday",
    }
}

fn local_date_to_time_date(date: LocalDate) -> Option<Date> {
    let month = Month::try_from(date.1).ok()?;
    Date::from_calendar_date(date.0, month, date.2).ok()
}

pub fn format_day_label(date: LocalDate, today: LocalDate, tr: &Translate) -> SmolStr {
    let base = match local_date_to_time_date(date) {
        Some(d) => {
            let weekday = tr.text(weekday_key(d.weekday()));
            let month = tr.text(month_key(date.1));
            t!(
                tr,
                "widget.news.day_label",
                weekday = weekday,
                month = month,
                day = date.2,
                year = date.0
            )
        }
        None => format_smolstr!("{:04}-{:02}-{:02}", date.0, date.1, date.2),
    };
    let rel_key = if date == today {
        Some("widget.news.today")
    } else if yesterday_of(today) == Some(date) {
        Some("widget.news.yesterday")
    } else {
        None
    };
    match rel_key {
        Some(key) => {
            let rel = tr.text(key);
            format_smolstr!("{rel} · {base}")
        }
        None => base,
    }
}

pub fn format_day_header(
    date: LocalDate,
    today: LocalDate,
    count: usize,
    tr: &Translate,
) -> SmolStr {
    let label = format_day_label(date, today, tr);
    t!(
        tr,
        "widget.news.day_header_count",
        date = label,
        count = count
    )
}

pub fn format_relative_age(ts: UnixMillis, now: UnixMillis, tr: &Translate) -> SmolStr {
    let elapsed_ms = now.as_i64().saturating_sub(ts.as_i64()).max(0);
    if elapsed_ms < JUST_NOW_THRESHOLD_MS {
        return tr.text("widget.news.rel_just_now");
    }
    let secs = elapsed_ms / MILLIS_PER_SECOND;
    if secs < 60 {
        return t!(tr, "widget.news.rel_seconds", n = secs);
    }
    let mins = secs / 60;
    if mins < 60 {
        return t!(tr, "widget.news.rel_minutes", n = mins);
    }
    let hours = mins / 60;
    if hours < 24 {
        return t!(tr, "widget.news.rel_hours", n = hours);
    }
    let days = hours / 24;
    t!(tr, "widget.news.rel_days", n = days)
}

pub fn format_smart_time_cached(
    date: LocalDate,
    hms: (u8, u8, u8),
    ts: UnixMillis,
    now: UnixMillis,
    today: LocalDate,
    tr: &Translate,
) -> SmolStr {
    let (h, m, s) = hms;
    if date == today {
        let rel = format_relative_age(ts, now, tr);
        format_smolstr!("{h:02}:{m:02}:{s:02} · {rel}")
    } else {
        format_smolstr!("{:02}-{:02} {h:02}:{m:02}:{s:02}", date.1, date.2)
    }
}

pub fn format_smart_time(
    ts: UnixMillis,
    now: UnixMillis,
    offset: UtcOffset,
    tr: &Translate,
) -> SmolStr {
    let (date, h, m, s) = local_date_and_hms(ts, offset);
    let today = local_today(now, offset);
    format_smart_time_cached(date, (h, m, s), ts, now, today, tr)
}

pub fn format_full_timestamp(ts: UnixMillis, offset: UtcOffset) -> SmolStr {
    let ((year, month, day), h, m, s) = local_date_and_hms(ts, offset);
    let (oh, om, _) = offset.as_hms();
    let total_secs = offset.whole_seconds();
    if om == 0 {
        if total_secs >= 0 {
            format_smolstr!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC+{oh}")
        } else {
            format_smolstr!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC{oh}")
        }
    } else {
        let abs_m = om.abs();
        if total_secs >= 0 {
            format_smolstr!(
                "{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC+{oh}:{abs_m:02}"
            )
        } else {
            format_smolstr!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC{oh}:{abs_m:02}")
        }
    }
}

pub fn next_relative_bucket_boundary_ms(ts: UnixMillis, now: UnixMillis) -> Option<i64> {
    let ts_ms = ts.as_i64();
    let now_ms = now.as_i64();
    let elapsed_ms = now_ms.saturating_sub(ts_ms);
    if elapsed_ms < JUST_NOW_THRESHOLD_MS {
        return ts_ms.checked_add(JUST_NOW_THRESHOLD_MS);
    }
    if elapsed_ms < MILLIS_PER_MINUTE {
        let next_sec = (elapsed_ms / MILLIS_PER_SECOND) + 1;
        return ts_ms.checked_add(next_sec * MILLIS_PER_SECOND);
    }
    if elapsed_ms < MILLIS_PER_HOUR {
        let next_min = (elapsed_ms / MILLIS_PER_MINUTE) + 1;
        return ts_ms.checked_add(next_min * MILLIS_PER_MINUTE);
    }
    if elapsed_ms < MILLIS_PER_DAY {
        let next_hour = (elapsed_ms / MILLIS_PER_HOUR) + 1;
        return ts_ms.checked_add(next_hour * MILLIS_PER_HOUR);
    }
    None
}
