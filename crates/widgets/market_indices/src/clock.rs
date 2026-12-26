use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;
use jiff::Timestamp;
use smol_str::SmolStr;
use time::{OffsetDateTime, UtcOffset};

pub trait MarketIndicesClock: Send + Sync {
    fn now_ms(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemMarketIndicesClock;

impl MarketIndicesClock for SystemMarketIndicesClock {
    fn now_ms(&self) -> UnixMillis {
        UnixMillis::now()
    }
}

#[derive(Debug)]
pub struct ManualMarketIndicesClock {
    now_ms: AtomicI64,
}

impl ManualMarketIndicesClock {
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

impl Default for ManualMarketIndicesClock {
    fn default() -> Self {
        Self::new(UnixMillis::ZERO)
    }
}

impl MarketIndicesClock for ManualMarketIndicesClock {
    fn now_ms(&self) -> UnixMillis {
        let raw = self.now_ms.load(Ordering::Acquire).max(0);
        UnixMillis::new(raw).unwrap_or(UnixMillis::ZERO)
    }
}

pub fn now_timestamp(clock: &dyn MarketIndicesClock) -> Timestamp {
    let ms = clock.now_ms().as_i64();
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH)
}

pub fn now_sec(clock: &dyn MarketIndicesClock) -> i64 {
    clock.now_ms().as_secs()
}

pub fn format_hhmmss(timestamp_ms: i64, offset: UtcOffset) -> SmolStr {
    if timestamp_ms < 0 {
        return SmolStr::new_static("--:--:--");
    }
    let Some(local_dt) =
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
            .ok()
            .and_then(|dt| dt.checked_to_offset(offset))
    else {
        return SmolStr::new_static("--:--:--");
    };
    let h = local_dt.hour();
    let m = local_dt.minute();
    let s = local_dt.second();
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
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--:--:--"))
}

pub fn format_hhmm(timestamp_ms: i64, offset: UtcOffset) -> SmolStr {
    if timestamp_ms < 0 {
        return SmolStr::new_static("--:--");
    }
    let Some(local_dt) =
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
            .ok()
            .and_then(|dt| dt.checked_to_offset(offset))
    else {
        return SmolStr::new_static("--:--");
    };
    let h = local_dt.hour();
    let m = local_dt.minute();
    let buf = [
        b'0' + (h / 10),
        b'0' + (h % 10),
        b':',
        b'0' + (m / 10),
        b'0' + (m % 10),
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--:--"))
}
