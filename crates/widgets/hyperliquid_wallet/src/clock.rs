use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use data_core::time::UnixMillis;

pub trait WalletClock: Send + Sync {
    fn now_ms(&self) -> i64;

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

#[derive(Clone, Debug)]
pub struct ManualWalletClock(Arc<AtomicI64>);

impl Default for ManualWalletClock {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ManualWalletClock {
    pub fn new(initial_ms: i64) -> Self {
        Self(Arc::new(AtomicI64::new(initial_ms.max(0))))
    }

    pub fn set_ms(&self, next_ms: i64) {
        self.0.store(next_ms.max(0), Ordering::Release);
    }

    pub fn advance_ms(&self, delta_ms: i64) -> i64 {
        let mut current = self.0.load(Ordering::Acquire);
        loop {
            let next = current.saturating_add(delta_ms).max(0);
            match self
                .0
                .compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return next,
                Err(actual) => current = actual,
            }
        }
    }
}

impl WalletClock for ManualWalletClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Acquire).max(0)
    }
}
