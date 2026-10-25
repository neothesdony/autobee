//! A small token-bucket rate limiter shared by every REST client.
//!
//! Binance counts request weight per minute. The engine fans out four workers
//! per cycle, each of which can call several endpoints, and the Queen can then
//! name more coins to sense. Without a shared bucket those calls are unbounded,
//! and a burst of `429`s during a stop close is a missed close rather than a
//! slow one. This is not a weight-accurate model of Binance's accounting; it is
//! a ceiling that keeps the engine inside the limit with margin to spare.

use std::time::Duration;
use std::time::Instant;

use tokio::sync::Mutex;

pub struct RateLimiter {
    /// Tokens added per second.
    per_sec: f64,
    /// Maximum tokens held.
    burst: f64,
    state: Mutex<State>,
}

struct State {
    tokens: f64,
    at: Instant,
}

impl RateLimiter {
    pub fn new(per_sec: f64, burst: f64) -> Self {
        let per_sec = if per_sec.is_finite() && per_sec > 0.0 {
            per_sec
        } else {
            20.0
        };
        let burst = if burst.is_finite() && burst >= 1.0 {
            burst
        } else {
            per_sec
        };
        Self {
            per_sec,
            burst,
            state: Mutex::new(State {
                tokens: burst,
                at: Instant::now(),
            }),
        }
    }

    /// A limiter that never waits, for tests and for the paper path.
    pub fn unlimited() -> Self {
        Self {
            per_sec: f64::MAX,
            burst: f64::MAX,
            state: Mutex::new(State {
                tokens: f64::MAX,
                at: Instant::now(),
            }),
        }
    }

    /// Take one token, waiting for it when the bucket is empty.
    pub async fn acquire(&self) {
        loop {
            let wait = {
                let mut state = self.state.lock().await;
                let now = Instant::now();
                let elapsed = now.duration_since(state.at).as_secs_f64();
                state.at = now;
                state.tokens = (state.tokens + elapsed * self.per_sec).min(self.burst);
                if state.tokens >= 1.0 {
                    state.tokens -= 1.0;
                    return;
                }
                let missing = 1.0 - state.tokens;
                Duration::from_secs_f64((missing / self.per_sec).min(1.0))
            };
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RateLimiter;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn the_bucket_hands_out_the_burst_immediately() {
        let limiter = RateLimiter::new(1.0, 3.0);
        let start = Instant::now();
        for _ in 0..3 {
            limiter.acquire().await;
        }
        assert!(start.elapsed() < Duration::from_millis(200));
    }

    #[tokio::test]
    async fn an_exhausted_bucket_waits() {
        let limiter = RateLimiter::new(50.0, 1.0);
        limiter.acquire().await;
        let start = Instant::now();
        limiter.acquire().await;
        // 50/s means the second token takes about 20ms.
        assert!(start.elapsed() >= Duration::from_millis(10));
    }

    #[tokio::test]
    async fn a_nonsense_rate_falls_back_to_a_ceiling() {
        let limiter = RateLimiter::new(0.0, 0.0);
        limiter.acquire().await;
        limiter.acquire().await;
    }
}
