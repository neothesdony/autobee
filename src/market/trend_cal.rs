//! One trend calibration per `(symbol, timeframe, target_bars)`.
//!
//! Calibration is a property of the instrument's recent volatility, not of the
//! current candle window: the live payload is computed from 80–200 bars, and
//! calibrating on that window would fit the very regime the reading is meant
//! to describe. Measured p90/p10 of `R` is 3.73x on 60 bars, 2.21x on 200 and
//! 1.34x on 2000, so this cache fetches 1500 bars once per day instead.
//!
//! 1500 bars is a single public klines call. Measured `R` varies about 10%
//! between 1500 and 5000 bars, a ~5% z-scale error that is smaller than the
//! regime instability it sits on, so pagination is not worth the round trips.

use std::collections::HashMap;

use tokio::sync::RwLock;

use crate::exchange::types::MarketApi;
use crate::market::indicators::{TrendCal, calibrate_r};

/// How long one calibration is reused before it is refetched.
const TTL_SECS: i64 = 86_400;

/// How many candles one calibration fetch asks for.
const CALIBRATION_BARS: usize = 1500;

type Key = (String, String, u64);

#[derive(Debug, Clone, Copy)]
struct Entry {
    cal: TrendCal,
    fetched_at: i64,
}

/// A cache of trend calibrations keyed by symbol, timeframe and `target_bars`.
#[derive(Debug, Default)]
pub struct TrendCalCache {
    entries: RwLock<HashMap<Key, Entry>>,
}

impl TrendCalCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The calibration for this series, refreshing it when older than a day.
    ///
    /// A failed refresh keeps the last good calibration: a stale `R` is still
    /// a calibrated one, while dropping it would remove the feature from the
    /// channel's payload for a transient feed error.
    pub async fn get(
        &self,
        market: &dyn MarketApi,
        symbol: &str,
        tf: &str,
        target_bars: f64,
    ) -> Option<TrendCal> {
        if !target_bars.is_finite() || target_bars <= 1.0 {
            return None;
        }
        let key = key_for(symbol, tf, target_bars);
        let now = chrono::Utc::now().timestamp();
        {
            let entries = self.entries.read().await;
            if let Some(entry) = entries.get(&key) {
                if now - entry.fetched_at < TTL_SECS {
                    return Some(entry.cal);
                }
            }
        }

        let refreshed = match market.candles(symbol, tf, CALIBRATION_BARS).await {
            Ok(candles) => {
                calibrate_r(&candles, target_bars).and_then(|r| TrendCal::new(r, target_bars))
            }
            Err(_) => None,
        };
        match refreshed {
            Some(cal) => {
                self.entries.write().await.insert(
                    key,
                    Entry {
                        cal,
                        fetched_at: now,
                    },
                );
                Some(cal)
            }
            None => self.stale(&key).await,
        }
    }

    /// The last calibration for a key, regardless of age.
    async fn stale(&self, key: &Key) -> Option<TrendCal> {
        self.entries.read().await.get(key).map(|entry| entry.cal)
    }

    /// Age every entry past the TTL so the next `get` refreshes. Tests only.
    #[doc(hidden)]
    pub async fn expire_all_for_test(&self) {
        let mut entries = self.entries.write().await;
        for entry in entries.values_mut() {
            entry.fetched_at = 0;
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn key_for(symbol: &str, tf: &str, target_bars: f64) -> Key {
    (
        symbol.to_string(),
        tf.to_string(),
        (target_bars * 100.0) as u64,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use rust_decimal::Decimal;
    use rust_decimal::prelude::FromPrimitive;

    use super::*;
    use crate::exchange::types::{Candle, ExchangeError, Funding, Instrument, MarketApi, Ticker};

    /// Deterministic LCG walk, same generator as the indicator tests.
    fn walk(n: usize, vol: f64, seed: u64) -> Vec<Candle> {
        let mut state = seed;
        let mut price = 100_000.0_f64;
        let mut out = Vec::with_capacity(n);
        for index in 0..n {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let uniform = ((state >> 11) as f64) / ((1u64 << 53) as f64);
            let normal = (uniform - 0.5) * 3.464_101_616_137_663;
            price *= (vol * normal).exp();
            let decimal = Decimal::from_f64(price).unwrap();
            out.push(Candle {
                open_time: i64::try_from(index).unwrap_or(i64::MAX),
                open: decimal,
                high: decimal,
                low: decimal,
                close: decimal,
                volume: Decimal::ZERO,
                quote_volume: Decimal::ZERO,
                taker_buy_quote_volume: Decimal::ZERO,
            });
        }
        out
    }

    struct FakeMarket {
        candles: Vec<Candle>,
        fail_after: Option<usize>,
        calls: AtomicUsize,
    }

    impl FakeMarket {
        fn ok(candles: Vec<Candle>) -> Self {
            Self {
                candles,
                fail_after: None,
                calls: AtomicUsize::new(0),
            }
        }

        fn ok_then_fail(candles: Vec<Candle>, fail_after: usize) -> Self {
            Self {
                candles,
                fail_after: Some(fail_after),
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    #[async_trait]
    impl MarketApi for FakeMarket {
        async fn candles(
            &self,
            _symbol: &str,
            _interval: &str,
            _limit: usize,
        ) -> Result<Vec<Candle>, ExchangeError> {
            let n = self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail_after.is_some_and(|limit| n >= limit) {
                return Err(ExchangeError::Other("feed down".into()));
            }
            Ok(self.candles.clone())
        }

        async fn instruments(&self) -> Result<Vec<Instrument>, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }

        async fn funding(&self, _symbol: &str) -> Result<Funding, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }

        async fn open_interest(&self, _symbol: &str) -> Result<Decimal, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }

        async fn ticker(&self, _symbol: &str) -> Result<Ticker, ExchangeError> {
            Err(ExchangeError::Other("unused".into()))
        }
    }

    #[tokio::test]
    async fn caches_one_fetch_per_key() {
        let m = FakeMarket::ok(walk(1500, 0.006, 9));
        let c = TrendCalCache::new();
        assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some());
        assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some());
        assert_eq!(m.calls(), 1);
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_last_calibration() {
        let m = FakeMarket::ok_then_fail(walk(1500, 0.006, 9), 1);
        let c = TrendCalCache::new();
        assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some());
        c.expire_all_for_test().await;
        assert!(c.get(&m, "BTCUSDT", "1h", 20.0).await.is_some()); // stale beats none
    }

    #[tokio::test]
    async fn a_short_history_yields_no_calibration() {
        let m = FakeMarket::ok(walk(40, 0.006, 9));
        assert!(
            TrendCalCache::new()
                .get(&m, "BTCUSDT", "1h", 20.0)
                .await
                .is_none()
        );
    }
}
