use std::sync::atomic::{AtomicI64, Ordering};

use data_core::time::UnixMillis;

pub trait WalletClock: Send + Sync {
    fn now_ms(&self) -> i64;

    fn now_s(&self) -> f64 {
        self.now_ms() as f64 / 1000.0
    }

    fn now_unix(&self) -> UnixMillis {
        UnixMillis::new(self.now_ms().max(0)).unwrap_or(UnixMillis::ZERO)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemWalletClock;

impl WalletClock for SystemWalletClock {
    fn now_ms(&self) -> i64 {
        UnixMillis::now().as_i64()
    }
}

#[derive(Debug)]
pub struct ManualWalletClock {
    now_ms: AtomicI64,
}

impl Default for ManualWalletClock {
    fn default() -> Self {
        Self::new(1_700_000_000_000)
    }
}

impl ManualWalletClock {
    pub const fn new(initial_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(initial_ms),
        }
    }

    pub fn set_ms(&self, ms: i64) {
        self.now_ms.store(ms, Ordering::Release);
    }

    pub fn advance_ms(&self, delta_ms: i64) -> i64 {
        self.now_ms
            .fetch_add(delta_ms, Ordering::AcqRel)
            .saturating_add(delta_ms)
    }

    pub fn advance_secs(&self, secs: i64) -> i64 {
        self.advance_ms(secs.saturating_mul(1_000))
    }

    pub fn current_ms(&self) -> i64 {
        self.now_ms.load(Ordering::Acquire)
    }
}

impl WalletClock for ManualWalletClock {
    fn now_ms(&self) -> i64 {
        self.current_ms()
    }
}
