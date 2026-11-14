use autobees::agent::flow::taker_flow;
use autobees::exchange::types::Candle;
use rust_decimal::Decimal;
use serde_json::json;

fn bar(hour: i64, quote: f64, taker_buy: f64) -> Candle {
    let d = |v: f64| Decimal::try_from(v).unwrap();
    Candle {
        open_time: hour * 3_600_000,
        open: d(100.0),
        high: d(101.0),
        low: d(99.0),
        close: d(100.0),
        volume: d(quote / 100.0),
        quote_volume: d(quote),
        taker_buy_quote_volume: d(taker_buy),
    }
}

#[test]
fn taker_flow_is_positive_when_buyers_dominate() {
    let now = 30 * 3_600_000;
    let bars: Vec<Candle> = (0..24).map(|i| bar(i, 100.0, 70.0)).collect();
    assert!(taker_flow(&bars, now).unwrap() > 0.0);
    assert_eq!(taker_flow(&[], now), None);
}

#[test]
fn taker_flow_is_negative_when_sellers_dominate() {
    let now = 30 * 3_600_000;
    let bars: Vec<Candle> = (0..24).map(|i| bar(i, 100.0, 30.0)).collect();
    assert!(taker_flow(&bars, now).unwrap() < 0.0);
}

#[test]
fn the_in_progress_bar_never_counts() {
    let now = 30 * 3_600_000 + 1;
    let mut bars: Vec<Candle> = (0..24).map(|i| bar(i, 100.0, 10.0)).collect();
    // The bar that opened at `now`'s hour is still forming and is 100% buys.
    bars.push(bar(30, 1_000.0, 1_000.0));
    let flow = taker_flow(&bars, now).unwrap();
    assert!(
        flow < 0.0,
        "the in-progress bar must not be counted: {flow}"
    );
}

#[test]
fn fewer_than_24_completed_bars_is_no_reading() {
    let now = 30 * 3_600_000;
    let bars: Vec<Candle> = (0..23).map(|i| bar(i, 100.0, 70.0)).collect();
    assert_eq!(taker_flow(&bars, now), None);
}

#[test]
fn a_window_with_no_traded_value_is_no_reading() {
    let now = 30 * 3_600_000;
    let bars: Vec<Candle> = (0..24).map(|i| bar(i, 0.0, 0.0)).collect();
    assert_eq!(taker_flow(&bars, now), None);
}

#[test]
fn kline_parse_reads_the_taker_buy_quote_column() {
    let row = json!([0, "1", "1", "1", "1", "10", 1, "100", 1, "6", "70", "0"]);
    let parsed = autobees::exchange::binance::parse::parse_klines(&json!([row])).unwrap();
    assert_eq!(parsed[0].quote_volume, Decimal::from(100));
    assert_eq!(parsed[0].taker_buy_quote_volume, Decimal::from(70));
}
