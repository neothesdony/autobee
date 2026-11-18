use autobees::exchange::types::Candle;
use autobees::market::candles::{FIFTEEN_MIN_MS, completed_bars, completed_bars_with, interval_ms};
use rust_decimal::Decimal;

fn bar(open_time: i64, close: i64) -> Candle {
    Candle {
        open_time,
        open: Decimal::from(close),
        high: Decimal::from(close),
        low: Decimal::from(close),
        close: Decimal::from(close),
        volume: Decimal::from(100),
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

#[test]
fn a_15m_in_progress_bar_is_dropped() {
    // The third bar opens at 2 * 15m, so its window closes at 3 * 15m. One
    // millisecond past the second bar's close, it is still forming.
    let now = 2 * FIFTEEN_MIN_MS + 1;
    let bars = vec![
        bar(0, 100),
        bar(FIFTEEN_MIN_MS, 101),
        bar(2 * FIFTEEN_MIN_MS, 102),
    ];
    let completed = completed_bars_with(&bars, now, FIFTEEN_MIN_MS);
    assert_eq!(completed.len(), 2);
    assert_eq!(completed.last().unwrap().close, Decimal::from(101));
}

#[test]
fn the_1h_window_is_unchanged() {
    let now = 3 * 3_600_000 + 1;
    let bars = vec![bar(0, 100), bar(3_600_000, 101)];
    assert_eq!(completed_bars(&bars, now).len(), 2);
}

#[test]
fn interval_ms_maps_the_gate_timeframes() {
    assert_eq!(interval_ms("15m"), Some(900_000));
    assert_eq!(interval_ms("1h"), Some(3_600_000));
    assert_eq!(interval_ms("4h"), Some(14_400_000));
    assert_eq!(interval_ms("1d"), Some(86_400_000));
    assert_eq!(
        interval_ms("1M"),
        None,
        "a calendar month is not a fixed duration"
    );
    assert_eq!(interval_ms("7m"), None);
}
