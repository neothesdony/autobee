use autobees::agent::triggers::{atr, funding_flipped, moved, stop_near};
use autobees::exchange::types::Candle;
use rust_decimal::Decimal;

fn candle(high: i64, low: i64, close: i64) -> Candle {
    Candle {
        open_time: 0,
        open: Decimal::from(close),
        high: Decimal::from(high),
        low: Decimal::from(low),
        close: Decimal::from(close),
        volume: Decimal::ONE,
        quote_volume: Decimal::ONE,
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

#[test]
fn atr_is_average_true_range() {
    let candles = vec![candle(10, 8, 9), candle(12, 9, 11), candle(13, 11, 12)];
    // TRs: max(12-9, |12-9|, |9-9|)=3; max(13-11, |13-11|, |11-11|)=2 -> 2.5
    assert_eq!(atr(&candles, 2), Decimal::new(25, 1));
}

#[test]
fn move_and_stop_thresholds() {
    let atr = Decimal::from(2);
    assert!(moved(Decimal::from(100), Decimal::from(103), atr, 1.0));
    assert!(!moved(Decimal::from(100), Decimal::from(101), atr, 1.0));
    assert!(stop_near(Decimal::from(100), Decimal::from(99), atr, 1.0));
    assert!(!stop_near(Decimal::from(100), Decimal::from(90), atr, 1.0));
}

#[test]
fn funding_flip_needs_a_sign_change() {
    assert!(funding_flipped(Decimal::new(1, 4), Decimal::new(-1, 4)));
    assert!(!funding_flipped(Decimal::new(1, 4), Decimal::new(2, 4)));
    assert!(!funding_flipped(Decimal::new(-1, 4), Decimal::ZERO));
}
