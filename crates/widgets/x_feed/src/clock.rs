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

pub fn format_count(value: u64) -> SmolStr {
    let digits = value.to_string();
    if digits.len() <= 3 {
        return SmolStr::new(digits);
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        let remaining = digits.len() - idx;
        if idx > 0 && remaining.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    SmolStr::new(out)
}

fn offset_datetime(timestamp_ms: i64, zone: UtcOffset) -> Option<OffsetDateTime> {
    let nanos = i128::from(timestamp_ms).checked_mul(1_000_000)?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()?
        .checked_to_offset(zone)
}
