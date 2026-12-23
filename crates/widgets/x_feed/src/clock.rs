use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;
use i18n::{t, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};

pub trait XFeedClock: Send + Sync {
    fn now_ms(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemXFeedClock;

impl XFeedClock for SystemXFeedClock {
    fn now_ms(&self) -> UnixMillis {
        UnixMillis::now()
    }
}

#[derive(Debug)]
pub struct ManualXFeedClock {
    now_ms: AtomicI64,
}

impl ManualXFeedClock {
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

impl XFeedClock for ManualXFeedClock {
    fn now_ms(&self) -> UnixMillis {
        let raw = self.now_ms.load(Ordering::Acquire).max(0);
        UnixMillis::new(raw).unwrap_or(UnixMillis::ZERO)
    }
}

pub fn format_relative_time(
    timestamp_ms: i64,
    now_ms: i64,
    zone: UtcOffset,
    translate: &Translate,
) -> SmolStr {
    let delta_secs = now_ms.saturating_sub(timestamp_ms).max(0) / 1_000;
    if delta_secs < 60 {
        return t!(translate, "widget.x_feed.age_seconds", count = delta_secs);
    }
    if delta_secs < 3_600 {
        let mins = delta_secs / 60;
        return t!(translate, "widget.x_feed.age_minutes", count = mins);
    }
    if delta_secs < 86_400 {
        let hours = delta_secs / 3_600;
        return t!(translate, "widget.x_feed.age_hours", count = hours);
    }

    let post_dt = offset_datetime(timestamp_ms, zone);
    let now_dt = offset_datetime(now_ms, zone);
    match (post_dt, now_dt) {
        (Some(dt), Some(now)) if dt.year() == now.year() => {
            let month = u8::from(dt.month());
            let day = dt.day();
            t!(
                translate,
                "widget.x_feed.age_date",
                month = month,
                day = day
            )
        }
        (Some(dt), _) => {
            let year = dt.year();
            let month = u8::from(dt.month());
            let day = dt.day();
            t!(
                translate,
                "widget.x_feed.age_full_date",
                year = year,
                month = month,
                day = day
            )
        }
        (None, _) => SmolStr::new_static("--"),
    }
}

pub fn format_absolute_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    offset_datetime(timestamp_ms, zone).map_or_else(
        || SmolStr::new_static("--"),
        |dt| {
            format_smolstr!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                dt.year(),
                u8::from(dt.month()),
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        },
    )
}

pub const MILLIS_PER_SECOND: i64 = 1_000;
pub const MILLIS_PER_MINUTE: i64 = 60_000;
pub const MILLIS_PER_HOUR: i64 = 3_600_000;
pub const MILLIS_PER_DAY: i64 = 86_400_000;

pub fn next_relative_bucket_boundary_ms(timestamp_ms: i64, now_ms: i64) -> Option<i64> {
    let elapsed_ms = now_ms.saturating_sub(timestamp_ms);
    if elapsed_ms < 0 {
        return timestamp_ms.checked_add(MILLIS_PER_SECOND);
    }
    if elapsed_ms < MILLIS_PER_MINUTE {
        let next_sec = (elapsed_ms / MILLIS_PER_SECOND) + 1;
        return timestamp_ms.checked_add(next_sec * MILLIS_PER_SECOND);
    }
    if elapsed_ms < MILLIS_PER_HOUR {
        let next_min = (elapsed_ms / MILLIS_PER_MINUTE) + 1;
        return timestamp_ms.checked_add(next_min * MILLIS_PER_MINUTE);
    }
    if elapsed_ms < MILLIS_PER_DAY {
        let next_hour = (elapsed_ms / MILLIS_PER_HOUR) + 1;
        return timestamp_ms.checked_add(next_hour * MILLIS_PER_HOUR);
    }
    None
}

pub fn format_count(mut value: u64) -> SmolStr {
    if value == 0 {
        return SmolStr::new_static("0");
    }
    let mut buf = [0u8; 26];
    let mut pos = buf.len();
    let mut group_digits = 0usize;
    while value > 0 {
        if group_digits == 3 {
            pos -= 1;
            buf[pos] = b',';
            group_digits = 0;
        }
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
        group_digits += 1;
    }
    let s = std::str::from_utf8(&buf[pos..]).unwrap_or("0");
    SmolStr::new(s)
}

fn offset_datetime(timestamp_ms: i64, zone: UtcOffset) -> Option<OffsetDateTime> {
    let nanos = i128::from(timestamp_ms).checked_mul(1_000_000)?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()?
        .checked_to_offset(zone)
}
