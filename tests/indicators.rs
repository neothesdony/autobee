use autobees::exchange::types::Candle;
use autobees::market::indicators::{atr, ema, rsi, sma};
use rust_decimal::Decimal;

fn candles(closes: &[i64]) -> Vec<Candle> {
    closes
        .iter()
        .map(|c| Candle {
            open_time: 0,
            open: Decimal::from(*c),
            high: Decimal::from(*c + 1),
            low: Decimal::from(*c - 1),
            close: Decimal::from(*c),
            volume: Decimal::ONE,
            quote_volume: Decimal::ONE,
            taker_buy_quote_volume: Decimal::ZERO,
        })
        .collect()
}

#[test]
fn sma_and_ema() {
    let values: Vec<Decimal> = (1..=5).map(Decimal::from).collect();
    assert_eq!(sma(&values, 3).unwrap(), Decimal::from(4));
    assert!(ema(&values, 3).is_some());
    assert!(sma(&values, 9).is_none());
}

#[test]
fn rsi_is_100_without_losses() {
    let values: Vec<Decimal> = (1..=10).map(Decimal::from).collect();
    assert_eq!(rsi(&values, 5).unwrap(), Decimal::from(100));
}

#[test]
fn atr_reads_true_range() {
    let c = candles(&[10, 12, 13]);
    // TRs: 3 then 2 -> 2.5
    assert_eq!(atr(&c, 2), Decimal::new(25, 1));
}
