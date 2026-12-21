use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;
use jiff::Timestamp;

pub trait MarketIndicesClock: Send + Sync {
    fn now_ms(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemIndicesClock;

impl MarketIndicesClock for SystemIndicesClock {
    fn now_ms(&self) -> UnixMillis {
        UnixMillis::now()
    }
}

#[derive(Debug)]
pub struct ManualIndicesClock {
    now_ms: AtomicI64,
}

impl ManualIndicesClock {
    pub fn new(initial: UnixMillis) -> Self {
        Self {
            now_ms: AtomicI64::new(initial.as_i64().max(0)),
        }
    }

    pub fn from_i64(initial_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(initial_ms.max(0)),
        }
    }

    pub fn set(&self, next: UnixMillis) {
        self.now_ms.store(next.as_i64().max(0), Ordering::Release);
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

impl MarketIndicesClock for ManualIndicesClock {
    fn now_ms(&self) -> UnixMillis {
        let raw = self.now_ms.load(Ordering::Acquire).max(0);
        UnixMillis::new(raw).unwrap_or(UnixMillis::ZERO)
    }
}

pub fn now_timestamp(now_ms: UnixMillis) -> Timestamp {
    Timestamp::from_millisecond(now_ms.as_i64()).unwrap_or(Timestamp::UNIX_EPOCH)
}
