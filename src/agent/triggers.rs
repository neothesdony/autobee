use rust_decimal::Decimal;
use rust_decimal::prelude::Signed;

pub use crate::market::indicators::atr;

/// ATR multiple move since the last thought.
pub fn moved(prev: Decimal, now: Decimal, atr: Decimal, multiple: f64) -> bool {
    if atr.is_zero() {
        return false;
    }
    let threshold = atr * Decimal::try_from(multiple).unwrap_or(Decimal::ONE);
    (now - prev).abs() >= threshold
}

/// Mark is within `multiple` ATR of the stop.
pub fn stop_near(mark: Decimal, stop: Decimal, atr: Decimal, multiple: f64) -> bool {
    if atr.is_zero() {
        return false;
    }
    let threshold = atr * Decimal::try_from(multiple).unwrap_or(Decimal::ONE);
    (mark - stop).abs() <= threshold
}

pub fn funding_flipped(prev: Decimal, now: Decimal) -> bool {
    !now.is_zero() && prev.signum() != now.signum()
}
