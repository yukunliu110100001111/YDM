//! Speed limits (token bucket, SPEC §3.4) and per-host connection limits
//! with automatic back-off on 429/503 (SPEC §3.2).

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

/// Token-bucket rate limiter. The rate can be changed at any time and takes
/// effect for the next chunk. `0` means unlimited.
#[derive(Debug)]
pub struct RateLimiter {
    rate: AtomicU64,
    /// One waiter at a time. Dropping a wait releases its place without
    /// leaving a potentially hours-long token debt for another task.
    queue: tokio::sync::Mutex<()>,
    bucket: Mutex<Bucket>,
}

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Arc<Self> {
        Arc::new(Self {
            rate: AtomicU64::new(bytes_per_sec),
            queue: tokio::sync::Mutex::new(()),
            bucket: Mutex::new(Bucket {
                tokens: 0.0,
                last: Instant::now(),
            }),
        })
    }

    pub fn unlimited() -> Arc<Self> {
        Self::new(0)
    }

    pub fn rate(&self) -> u64 {
        self.rate.load(Ordering::Relaxed)
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        self.rate.store(bytes_per_sec, Ordering::Relaxed);
        // Forget accumulated debt so the new rate applies right away.
        if let Ok(mut b) = self.bucket.lock() {
            b.tokens = 0.0;
            b.last = Instant::now();
        }
    }

    /// Account for `n` bytes, sleeping as needed to stay under the rate.
    pub async fn acquire(&self, n: usize) {
        if self.rate() == 0 {
            return;
        }
        let _turn = self.queue.lock().await;
        loop {
            let wait = {
                let mut b = self
                    .bucket
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let rate = self.rate() as f64;
                if rate == 0.0 {
                    return;
                }
                let now = Instant::now();
                let cap = (rate / 4.0).max(64.0 * 1024.0).max(n as f64);
                b.tokens = (b.tokens + now.duration_since(b.last).as_secs_f64() * rate).min(cap);
                b.last = now;
                if b.tokens >= n as f64 {
                    b.tokens -= n as f64;
                    return;
                }
                // Recheck on a short interval so rate changes take effect promptly.
                Duration::from_secs_f64(((n as f64 - b.tokens) / rate).min(0.05))
            };
            tokio::time::sleep(wait).await;
        }
    }

    pub(crate) async fn acquire_or_cancel(
        &self,
        n: usize,
        cancel: &crate::CancelToken,
    ) -> crate::Result<()> {
        // Avoid allocating a watch receiver per network chunk on the common
        // unlimited path. Read the rate every time for live settings changes.
        if self.rate() == 0 {
            return if cancel.is_cancelled() {
                Err(crate::Error::Cancelled)
            } else {
                Ok(())
            };
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(crate::Error::Cancelled),
            _ = self.acquire(n) => Ok(()),
        }
    }
}

/// Per-host connection limits shared by all downloads of one engine.
#[derive(Debug)]
pub struct HostLimiter {
    default_max: AtomicUsize,
    hosts: Mutex<HashMap<String, Arc<HostSlot>>>,
}

/// Concurrency state for one host.
#[derive(Debug)]
pub struct HostSlot {
    sem: Arc<Semaphore>,
    /// Current allowed concurrency (≤ max).
    limit: AtomicUsize,
    max: usize,
    state: Mutex<SlotState>,
}

#[derive(Debug)]
struct SlotState {
    backoff_until: Option<Instant>,
    last_throttle: Option<Instant>,
}

/// Minimum quiet period after a throttle before concurrency grows again.
const RECOVER_AFTER: Duration = Duration::from_secs(30);

impl HostLimiter {
    pub fn new(default_max: usize) -> Arc<Self> {
        Arc::new(Self {
            default_max: AtomicUsize::new(default_max.max(1)),
            hosts: Mutex::new(HashMap::new()),
        })
    }

    pub fn slot(&self, host: &str) -> Arc<HostSlot> {
        let mut map = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(host.to_string())
            .or_insert_with(|| {
                let max = self.default_max.load(Ordering::Relaxed);
                Arc::new(HostSlot {
                    sem: Arc::new(Semaphore::new(max)),
                    limit: AtomicUsize::new(max),
                    max,
                    state: Mutex::new(SlotState {
                        backoff_until: None,
                        last_throttle: None,
                    }),
                })
            })
            .clone()
    }
}

impl HostSlot {
    /// Wait for any back-off to pass, then for a free connection slot.
    pub async fn acquire(&self) -> Option<OwnedSemaphorePermit> {
        loop {
            let until = self.state.lock().ok().and_then(|s| s.backoff_until);
            match until {
                Some(t) if t > Instant::now() => tokio::time::sleep_until(t).await,
                _ => break,
            }
        }
        self.sem.clone().acquire_owned().await.ok()
    }

    /// Current allowed concurrency.
    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// The server pushed back (429/503/refused): lower concurrency by one
    /// (not below 1) and pause new requests for `retry_after` (default 1 s).
    pub fn throttle(&self, retry_after: Option<Duration>) {
        let now = Instant::now();
        let delay = retry_after
            .unwrap_or(Duration::from_secs(1))
            .min(Duration::from_secs(300));
        if let Ok(mut s) = self.state.lock() {
            let until = now + delay;
            s.backoff_until = Some(s.backoff_until.map_or(until, |u| u.max(until)));
            s.last_throttle = Some(now);
        }
        let cur = self.limit.load(Ordering::Relaxed);
        if cur > 1
            && self
                .limit
                .compare_exchange(cur, cur - 1, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            // Permanently remove one permit (it may be in use; tokio forgets
            // it as soon as one is available).
            let sem = self.sem.clone();
            tokio::spawn(async move {
                if let Ok(p) = sem.acquire_owned().await {
                    p.forget();
                }
            });
            tracing::info!(
                limit = cur - 1,
                ?delay,
                "host throttled, lowering concurrency"
            );
        }
    }

    /// A request succeeded: after a quiet period, allow one more connection.
    pub fn success(&self) {
        let quiet = self
            .state
            .lock()
            .ok()
            .is_some_and(|s| s.last_throttle.is_none_or(|t| t.elapsed() >= RECOVER_AFTER));
        let cur = self.limit.load(Ordering::Relaxed);
        if quiet
            && cur < self.max
            && self
                .limit
                .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            self.sem.add_permits(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rate_limiter_paces() {
        let rl = RateLimiter::new(1024 * 1024);
        let t = std::time::Instant::now();
        // 64 KiB burst is free, the remaining 448 KiB take ~0.44 s.
        for _ in 0..32 {
            rl.acquire(16 * 1024).await;
        }
        let secs = t.elapsed().as_secs_f64();
        assert!(secs > 0.35 && secs < 0.8, "{secs}");
    }

    #[tokio::test]
    async fn rate_change_wakes_sleepers() {
        let rl = RateLimiter::new(1024);
        // Builds a long debt (~10 s at 1 KiB/s)...
        let rl2 = rl.clone();
        let t = std::time::Instant::now();
        let h = tokio::spawn(async move {
            rl2.acquire(64 * 1024).await;
            rl2.acquire(10 * 1024).await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        rl.set_rate(0);
        h.await.unwrap();
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn dropped_wait_does_not_block_the_next_task() {
        let rl = RateLimiter::new(1024);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), rl.acquire(1 << 20))
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_millis(500), rl.acquire(16))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unlimited_does_not_wait() {
        let rl = RateLimiter::unlimited();
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            rl.acquire(1 << 20).await;
        }
        assert!(t.elapsed().as_millis() < 100);
    }

    #[tokio::test]
    async fn host_slot_limits_and_throttles() {
        let hl = HostLimiter::new(3);
        let slot = hl.slot("example.com");
        let a = slot.acquire().await.unwrap();
        let _b = slot.acquire().await.unwrap();
        let _c = slot.acquire().await.unwrap();
        assert_eq!(slot.sem.available_permits(), 0);
        slot.throttle(Some(Duration::from_millis(10)));
        assert_eq!(slot.limit(), 2);
        drop(a); // freed permit is forgotten by the throttle task
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(slot.sem.available_permits(), 0);
        // Same slot object for the same host.
        assert!(Arc::ptr_eq(&slot, &hl.slot("example.com")));
    }
}
