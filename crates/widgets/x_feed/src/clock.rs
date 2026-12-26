use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;
use i18n::{t, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset, Weekday};

pub const MILLIS_PER_SECOND: i64 = 1_000;
pub const MILLIS_PER_MINUTE: i64 = 60_000;
pub const MILLIS_PER_HOUR: i64 = 3_600_000;
pub const MILLIS_PER_DAY: i64 = 86_400_000;

pub type LocalDate = (i32, u8, u8);

pub trait XFeedClock: Send + Sync + 'static {
    fn now_ms(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemXFeedClock;

impl XFeedClock for SystemXFeedClock {
    fn now_ms(&self) -> UnixMillis {
        let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
        let ms = i64::try_from(nanos / 1_000_000).unwrap_or(0);
        UnixMillis::new(ms).unwrap_or(UnixMillis::ZERO)
    }
}

#[derive(Debug)]
pub struct ManualXFeedClock(AtomicI64);

impl ManualXFeedClock {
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

impl XFeedClock for ManualXFeedClock {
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

pub fn local_date_of(ts: UnixMillis, offset: UtcOffset) -> LocalDate {
    local_date_and_hms(ts, offset).0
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
        1 => "widget.x_feed.month.january",
        2 => "widget.x_feed.month.february",
        3 => "widget.x_feed.month.march",
        4 => "widget.x_feed.month.april",
        5 => "widget.x_feed.month.may",
        6 => "widget.x_feed.month.june",
        7 => "widget.x_feed.month.july",
        8 => "widget.x_feed.month.august",
        9 => "widget.x_feed.month.september",
        10 => "widget.x_feed.month.october",
        11 => "widget.x_feed.month.november",
        12 => "widget.x_feed.month.december",
        _ => "widget.x_feed.month.january",
    }
}

pub const fn month_short_key(month: u8) -> &'static str {
    match month {
        1 => "widget.x_feed.month_short.january",
        2 => "widget.x_feed.month_short.february",
        3 => "widget.x_feed.month_short.march",
        4 => "widget.x_feed.month_short.april",
        5 => "widget.x_feed.month_short.may",
        6 => "widget.x_feed.month_short.june",
        7 => "widget.x_feed.month_short.july",
        8 => "widget.x_feed.month_short.august",
        9 => "widget.x_feed.month_short.september",
        10 => "widget.x_feed.month_short.october",
        11 => "widget.x_feed.month_short.november",
        12 => "widget.x_feed.month_short.december",
        _ => "widget.x_feed.month_short.january",
    }
}

pub const fn weekday_key(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "widget.x_feed.weekday.monday",
        Weekday::Tuesday => "widget.x_feed.weekday.tuesday",
        Weekday::Wednesday => "widget.x_feed.weekday.wednesday",
        Weekday::Thursday => "widget.x_feed.weekday.thursday",
        Weekday::Friday => "widget.x_feed.weekday.friday",
        Weekday::Saturday => "widget.x_feed.weekday.saturday",
        Weekday::Sunday => "widget.x_feed.weekday.sunday",
    }
}

fn local_date_to_time_date(date: LocalDate) -> Option<Date> {
    let month = Month::try_from(date.1).ok()?;
    Date::from_calendar_date(date.0, month, date.2).ok()
}

pub fn format_hms_parts(h: u8, m: u8, s: u8) -> SmolStr {
    format_smolstr!("{h:02}:{m:02}:{s:02}")
}

pub fn format_hms_local(ts: UnixMillis, offset: UtcOffset) -> SmolStr {
    let (_, h, m, s) = local_date_and_hms(ts, offset);
    format_hms_parts(h, m, s)
}

pub fn format_iso_date_local(ts: UnixMillis, offset: UtcOffset) -> SmolStr {
    let (year, month, day) = local_date_of(ts, offset);
    format_smolstr!("{year:04}-{month:02}-{day:02}")
}

pub fn format_day_mon_date(date: LocalDate, tr: &Translate) -> SmolStr {
    let month = tr.text(month_short_key(date.1));
    t!(tr, "widget.x_feed.day_mon", day = date.2, month = month)
}

pub fn format_day_mon_local(ts: UnixMillis, offset: UtcOffset, tr: &Translate) -> SmolStr {
    let date = local_date_of(ts, offset);
    format_day_mon_date(date, tr)
}

pub fn format_day_label(date: LocalDate, today: LocalDate, tr: &Translate) -> SmolStr {
    let base = match local_date_to_time_date(date) {
        Some(d) => {
            let weekday = tr.text(weekday_key(d.weekday()));
            let month = tr.text(month_key(date.1));
            t!(
                tr,
                "widget.x_feed.day_label",
                weekday = weekday,
                month = month,
                day = date.2,
                year = date.0
            )
        }
        None => format_smolstr!("{:04}-{:02}-{:02}", date.0, date.1, date.2),
    };
    let rel_key = if date == today {
        Some("widget.x_feed.today")
    } else if yesterday_of(today) == Some(date) {
        Some("widget.x_feed.yesterday")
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
        "widget.x_feed.day_header_count",
        date = label,
        count = count
    )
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
