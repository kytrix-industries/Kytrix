use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;

pub const SCANNER_AUTO_REFRESH_INTERVAL_MS: i64 = 30_000;

pub trait PredictionClock: Send + Sync {
    fn now_ms(&self) -> i64;

    fn now_unix(&self) -> UnixMillis {
        UnixMillis::new(self.now_ms().max(0)).unwrap_or(UnixMillis::ZERO)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemPredictionClock;

impl PredictionClock for SystemPredictionClock {
    fn now_ms(&self) -> i64 {
        UnixMillis::now().as_i64()
    }
}

#[derive(Debug)]
pub struct ManualPredictionClock {
    now_ms: AtomicI64,
}

impl ManualPredictionClock {
    pub fn new(initial_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(initial_ms.max(0)),
        }
    }

    pub fn set(&self, next_ms: i64) {
        self.now_ms.store(next_ms.max(0), Ordering::Release);
    }

    pub fn advance_ms(&self, delta_ms: i64) -> i64 {
        let mut current = self.now_ms.load(Ordering::Acquire);
        loop {
            let next = current.saturating_add(delta_ms).max(0);
            match self.now_ms.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return next,
                Err(actual) => current = actual,
            }
        }
    }

    pub fn advance_secs(&self, delta_secs: i64) -> i64 {
        self.advance_ms(delta_secs.saturating_mul(1_000))
    }
}

impl Default for ManualPredictionClock {
    fn default() -> Self {
        Self::new(0)
    }
}

impl PredictionClock for ManualPredictionClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::Acquire).max(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScannerRefreshSchedule {
    interval_ms: i64,
    last_refresh_ms: Option<i64>,
}

impl ScannerRefreshSchedule {
    pub const fn new(interval_ms: i64) -> Self {
        let safe_interval = if interval_ms > 0 {
            interval_ms
        } else {
            SCANNER_AUTO_REFRESH_INTERVAL_MS
        };
        Self {
            interval_ms: safe_interval,
            last_refresh_ms: None,
        }
    }

    pub const fn interval_ms(&self) -> i64 {
        self.interval_ms
    }

    pub const fn last_refresh_ms(&self) -> Option<i64> {
        self.last_refresh_ms
    }

    pub fn mark_refreshed(&mut self, now_ms: i64) {
        self.last_refresh_ms = Some(now_ms.max(0));
    }

    pub fn reset(&mut self) {
        self.last_refresh_ms = None;
    }

    pub fn is_due(&self, now_ms: i64, visible: bool) -> bool {
        if !visible {
            return false;
        }
        match self.last_refresh_ms {
            None => true,
            Some(last) => now_ms.saturating_sub(last) >= self.interval_ms,
        }
    }

    pub fn seconds_until_refresh(&self, now_ms: i64) -> u64 {
        let Some(last) = self.last_refresh_ms else {
            return 0;
        };
        let elapsed = now_ms.saturating_sub(last).max(0);
        if elapsed >= self.interval_ms {
            return 0;
        }
        let rem_ms = self.interval_ms - elapsed;
        ((rem_ms + 999) / 1_000) as u64
    }

    pub fn elapsed_ms(&self, now_ms: i64) -> Option<i64> {
        self.last_refresh_ms
            .map(|last| now_ms.saturating_sub(last).max(0))
    }
}

impl Default for ScannerRefreshSchedule {
    fn default() -> Self {
        Self::new(SCANNER_AUTO_REFRESH_INTERVAL_MS)
    }
}
