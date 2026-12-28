use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use market_model::error::MarketError;
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::RateLimitConfig;

pub(crate) const WEIGHT_LIGHT: u32 = 2;
pub(crate) const WEIGHT_HEAVY: u32 = 20;
pub(crate) const WEIGHT_USER_ROLE: u32 = 60;
pub(crate) const ITEMS_PER_EXTRA_WEIGHT: usize = 20;

const MIN_INTERVAL_NS: u128 = 1_000_000;
const NANOS_PER_SEC: u128 = 1_000_000_000;

struct GcraState {
    tat_ns: u128,
    penalty_until_ns: u128,
}

struct GcraRefundGuard<'a> {
    state: &'a Mutex<GcraState>,
    origin: Instant,
    cost_ns: u128,
    armed: bool,
}

impl Drop for GcraRefundGuard<'_> {
    fn drop(&mut self) {
        if self.armed && self.cost_ns > 0 {
            let now_ns = Instant::now()
                .saturating_duration_since(self.origin)
                .as_nanos();
            let mut guard = self.state.lock();
            guard.tat_ns = guard.tat_ns.saturating_sub(self.cost_ns).max(now_ns);
        }
    }
}

pub(crate) struct RateLimiter {
    config: RateLimitConfig,
    capacity: u32,
    interval_ns: u128,
    origin: Instant,
    state: Mutex<GcraState>,
    jitter_seq: AtomicU64,
}

impl RateLimiter {
    pub(crate) fn new(config: RateLimitConfig) -> Self {
        let capacity = config.capacity.max(1);
        let interval_ns = config.refill_interval.as_nanos().max(MIN_INTERVAL_NS);
        Self {
            config,
            capacity,
            interval_ns,
            origin: Instant::now(),
            state: Mutex::new(GcraState {
                tat_ns: 0,
                penalty_until_ns: 0,
            }),
            jitter_seq: AtomicU64::new(0),
        }
    }

    pub(crate) const fn max_retries(&self) -> u32 {
        self.config.max_retries
    }

    pub(crate) fn retry_delay(&self, attempt: u32, retry_after_header: Option<&str>) -> Duration {
        if let Some(secs) = retry_after_header.and_then(|v| v.trim().parse::<u64>().ok()) {
            return Duration::from_secs(secs).min(self.config.max_retry_delay);
        }
        let shift = attempt.min(16);
        let base = self.config.base_retry_delay.saturating_mul(1u32 << shift);
        let jitter_step = (self.jitter_seq.fetch_add(1, Ordering::Relaxed) % 4) as u32;
        let jitter = (self.config.base_retry_delay / 8).saturating_mul(jitter_step);
        base.saturating_add(jitter).min(self.config.max_retry_delay)
    }

    pub(crate) fn penalize_for(&self, delay: Duration) {
        if delay.is_zero() {
            return;
        }
        let now_ns = Instant::now()
            .saturating_duration_since(self.origin)
            .as_nanos();
        let until_ns = now_ns.saturating_add(delay.as_nanos());
        let mut guard = self.state.lock();
        guard.penalty_until_ns = guard.penalty_until_ns.max(until_ns);
        guard.tat_ns = guard.tat_ns.max(until_ns);
    }

    pub(crate) fn debit_post_response(&self, extra_weight: u32) {
        if extra_weight == 0 {
            return;
        }
        let capped = extra_weight.min(self.capacity.saturating_mul(2));
        let extra_cost = u128::from(capped)
            .saturating_mul(self.interval_ns)
            .div_ceil(u128::from(self.capacity));
        let now_ns = Instant::now()
            .saturating_duration_since(self.origin)
            .as_nanos();
        let mut guard = self.state.lock();
        guard.tat_ns = guard.tat_ns.max(now_ns).saturating_add(extra_cost);
    }

    pub(crate) fn debit_returned_items(&self, item_count: usize) {
        let extra = u32::try_from(item_count / ITEMS_PER_EXTRA_WEIGHT).unwrap_or(u32::MAX);
        self.debit_post_response(extra);
    }

    fn cost_ns(&self, weight: u32) -> u128 {
        let clamped = weight.min(self.capacity);
        if clamped == 0 {
            return 0;
        }
        u128::from(clamped)
            .saturating_mul(self.interval_ns)
            .div_ceil(u128::from(self.capacity))
    }

    pub(crate) async fn acquire(
        &self,
        weight: u32,
        cancel: &CancellationToken,
    ) -> Result<(), MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let cost = self.cost_ns(weight);
        let wait_ns = {
            let now_ns = Instant::now()
                .saturating_duration_since(self.origin)
                .as_nanos();
            let mut guard = self.state.lock();
            let base = guard.tat_ns.max(now_ns);
            let new_tat = base.saturating_add(cost);
            let allow_at = new_tat.saturating_sub(self.interval_ns);
            let ready_at = allow_at.max(guard.penalty_until_ns);
            guard.tat_ns = new_tat;
            ready_at.saturating_sub(now_ns)
        };
        if wait_ns == 0 {
            return Ok(());
        }
        let mut refund = GcraRefundGuard {
            state: &self.state,
            origin: self.origin,
            cost_ns: cost,
            armed: true,
        };
        let wait = duration_from_nanos_clamped(wait_ns);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            _ = tokio::time::sleep(wait) => {}
        }
        refund.armed = false;
        Ok(())
    }
}

pub(crate) fn duration_from_nanos_clamped(ns: u128) -> Duration {
    let secs = ns / NANOS_PER_SEC;
    if secs >= u128::from(u64::MAX) {
        return Duration::MAX;
    }
    let sub_ns = (ns % NANOS_PER_SEC) as u32;
    Duration::new(secs as u64, sub_ns)
}
