use rust_decimal::Decimal;

use crate::exchange::types::Candle;

pub fn sma(values: &[Decimal], period: usize) -> Option<Decimal> {
    if period == 0 || values.len() < period {
        return None;
    }
    let sum: Decimal = values[values.len() - period..].iter().sum();
    Some(sum / Decimal::from(period as u64))
}

pub fn ema(values: &[Decimal], period: usize) -> Option<Decimal> {
    if period == 0 || values.len() < period {
        return None;
    }
    let seed: Decimal = values[..period].iter().sum::<Decimal>() / Decimal::from(period as u64);
    let k = Decimal::from(2) / Decimal::from(period as u64 + 1);
    let mut value = seed;
    for v in &values[period..] {
        value = (*v - value) * k + value;
    }
    Some(value)
}

pub fn rsi(values: &[Decimal], period: usize) -> Option<Decimal> {
    if period == 0 || values.len() <= period {
        return None;
    }
    let window = &values[values.len() - period - 1..];
    let mut gains = Decimal::ZERO;
    let mut losses = Decimal::ZERO;
    for pair in window.windows(2) {
        let delta = pair[1] - pair[0];
        if delta.is_sign_negative() {
            losses += delta.abs();
        } else {
            gains += delta;
        }
    }
    if losses.is_zero() {
        return Some(Decimal::from(100));
    }
    let rs = gains / losses;
    Some(Decimal::from(100) - (Decimal::from(100) / (Decimal::ONE + rs)))
}

/// Wilder-style average true range.
pub fn atr(candles: &[Candle], period: usize) -> Decimal {
    if candles.len() < 2 {
        return Decimal::ZERO;
    }
    let start = candles.len().saturating_sub(period.max(1) + 1);
    let mut sum = Decimal::ZERO;
    let mut count = 0_u64;
    for pair in candles[start..].windows(2) {
        let high = pair[1].high;
        let low = pair[1].low;
        let prev_close = pair[0].close;
        let tr = (high - low)
            .max((high - prev_close).abs())
            .max((low - prev_close).abs());
        sum += tr;
        count += 1;
    }
    if count == 0 {
        Decimal::ZERO
    } else {
        sum / Decimal::from(count)
    }
}
