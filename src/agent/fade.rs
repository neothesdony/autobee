//! A4 — a short that fades strength is not an entry.
//!
//! The playbook says "fade confirmed extension, never anticipate reversal".
//! Measured on six Binance perps over three years, shorting a 15m RSI14 at or
//! above 70 while the 15m EMA20 is still rising returned −0.27% at 24h before
//! costs, with t ≈ 6.4 against the short over ~25,000 events. The geometry was
//! 0/4 for −1.38 in the journal before the measurement existed. Code owns the
//! veto; the Queen keeps the thesis and the sizing.
//!
//! The reading is computed here, on completed 15m bars, so the gate never
//! depends on a reading whose timeframe is not written down. A number that
//! says `rsi14 = 79.64` without saying which interval produced it is not a
//! number this rule can use.

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::exchange::types::{Candle, MarketApi};
use crate::market::candles::{FIFTEEN_MIN_MS, completed_bars_with};

/// The conventional overbought line. The measurement fixes the sign of the
/// effect; the level itself (65, 70, 75) was not swept, and 70 is the least
/// aggressive of the three.
pub const FADE_RSI: f64 = 70.0;

/// The EMA20 slope is measured over this many completed 15m bars.
pub const FADE_SLOPE_BARS: usize = 4;

/// Completed bars needed before the reading is defined: 20 for the EMA20 at
/// the latest bar and again `FADE_SLOPE_BARS` earlier.
pub const FADE_MIN_BARS: usize = 20 + FADE_SLOPE_BARS;

/// How many 15m bars to ask the venue for. The gate needs
/// [`FADE_MIN_BARS`]; the rest is headroom for gaps.
pub const FADE_REQUEST_BARS: usize = 50;

/// One 15m reading of the fade condition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FadeReading {
    /// The last completed bar's 14-period RSI, on 15m closes.
    pub rsi14: f64,
    /// Percent change of the 15m EMA20 over the last `FADE_SLOPE_BARS` bars.
    pub ema_slope_pct: f64,
    /// True when the short fades a trend that has not turned.
    pub vetoed: bool,
}

/// The rule, on its own, so the threshold logic is testable without candles.
///
/// A flat EMA20 is not rising: the veto needs a strictly positive slope.
#[must_use]
pub fn is_fade(rsi14: f64, ema_slope_pct: f64) -> bool {
    rsi14.is_finite() && ema_slope_pct.is_finite() && rsi14 >= FADE_RSI && ema_slope_pct > 0.0
}

/// The fade reading from `candles`, or `None` when the series is too short or
/// the inputs cannot be priced. A half-formed bar is dropped first: the venue
/// returns the in-progress bar last, and a reading of noise is not a reading.
#[must_use]
pub fn fade_reading(candles: &[Candle], now_ms: i64) -> Option<FadeReading> {
    let completed = completed_bars_with(candles, now_ms, FIFTEEN_MIN_MS);
    if completed.len() < FADE_MIN_BARS {
        return None;
    }
    let closes: Vec<Decimal> = completed.iter().map(|candle| candle.close).collect();
    let rsi14 = crate::market::indicators::rsi(&closes, 14)?.to_f64()?;
    let ema_now = crate::market::indicators::ema(&closes, 20)?.to_f64()?;
    let before = &closes[..closes.len() - FADE_SLOPE_BARS];
    let ema_before = crate::market::indicators::ema(before, 20)?.to_f64()?;
    if !(rsi14.is_finite() && ema_now.is_finite() && ema_before.is_finite()) || ema_before <= 0.0 {
        return None;
    }
    let ema_slope_pct = (ema_now - ema_before) / ema_before * 100.0;
    Some(FadeReading {
        rsi14,
        ema_slope_pct,
        vetoed: is_fade(rsi14, ema_slope_pct),
    })
}

/// The gate's verdict for one coin.
#[derive(Debug, Clone, PartialEq)]
pub enum FadeVeto {
    /// The short is not a fade of a rising trend.
    Clear,
    /// The 15m reading is an overbought print inside a still-rising EMA20.
    Fading(FadeReading),
    /// The reading could not be taken. Missing is never permission to sell.
    Unreadable(String),
}

/// Read the 15m tape and apply the rule.
///
/// Any fetch or data failure is `Unreadable`, which the caller refuses: the
/// selection rules already treat a missing structure reading as a refusal,
/// and a short that cannot be priced is not a short the code can vouch for.
pub async fn short_fade_veto(market: &dyn MarketApi, coin: &str) -> FadeVeto {
    let candles = match market.candles(coin, "15m", FADE_REQUEST_BARS).await {
        Ok(candles) => candles,
        Err(err) => return FadeVeto::Unreadable(format!("{coin}: {err}")),
    };
    let now = chrono::Utc::now().timestamp_millis();
    match fade_reading(&candles, now) {
        Some(reading) if reading.vetoed => FadeVeto::Fading(reading),
        Some(_) => FadeVeto::Clear,
        None => FadeVeto::Unreadable(format!(
            "{coin}: fewer than {FADE_MIN_BARS} completed 15m bars"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: i64 = 1_700_000_000_000;

    fn series(closes: &[i64]) -> Vec<Candle> {
        closes
            .iter()
            .enumerate()
            .map(|(i, close)| {
                let price = Decimal::from(*close);
                Candle {
                    open_time: OPEN + i64::try_from(i).expect("a small bar index") * FIFTEEN_MIN_MS,
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume: Decimal::ONE,
                    quote_volume: Decimal::ONE,
                    taker_buy_quote_volume: Decimal::ZERO,
                }
            })
            .collect()
    }

    fn now_after(candles: &[Candle]) -> i64 {
        candles.last().map_or(0, |c| c.open_time) + FIFTEEN_MIN_MS
    }

    #[test]
    fn the_rule_needs_both_a_high_rsi_and_a_rising_ema() {
        assert!(is_fade(71.0, 0.1), "overbought inside a rising trend");
        assert!(is_fade(70.0, 0.1), "the threshold is inclusive");
        assert!(!is_fade(71.0, -0.1), "the trend already turned");
        assert!(!is_fade(71.0, 0.0), "a flat EMA is not rising");
        assert!(!is_fade(69.9, 0.5), "not overbought");
        assert!(!is_fade(f64::NAN, 0.5), "a reading that is not a number");
    }

    #[test]
    fn an_unbroken_rally_is_a_fade() {
        let closes: Vec<i64> = (100..=130).collect();
        let candles = series(&closes);
        let reading = fade_reading(&candles, now_after(&candles)).expect("a defined reading");
        assert_eq!(reading.rsi14, 100.0, "no down bars, so RSI is pinned");
        assert!(reading.ema_slope_pct > 0.0, "the EMA20 is rising");
        assert!(reading.vetoed);
    }

    #[test]
    fn the_in_progress_bar_is_not_read() {
        // 24 completed rally bars, then one huge down bar that has just
        // opened. Reading the unfinished bar would turn the EMA and let the
        // short through; the gate must read the completed window only.
        let mut closes: Vec<i64> = (100..=123).collect();
        closes.push(1);
        let candles = series(&closes);
        let partial_start = candles.last().map_or(0, |c| c.open_time);

        let during = fade_reading(&candles, partial_start + 1).expect("a defined reading");
        assert!(
            during.vetoed,
            "only the 24 completed bars count: {during:?}"
        );

        // Once the down bar closes it is part of the tape and the veto lifts.
        let after =
            fade_reading(&candles, partial_start + FIFTEEN_MIN_MS).expect("a defined reading");
        assert!(
            !after.vetoed,
            "the completed down bar clears the veto: {after:?}"
        );
    }

    #[test]
    fn a_short_series_is_not_a_reading() {
        let closes: Vec<i64> = (100..=120).collect();
        let candles = series(&closes);
        assert_eq!(fade_reading(&candles, now_after(&candles)), None);
    }
}
