use autobees::agent::levels::{breakdown_confirmed, prior_low};
use autobees::exchange::types::Candle;
use rust_decimal::Decimal;

fn candle(open: i64, high: i64, low: i64) -> Candle {
    Candle {
        open_time: 0,
        open: Decimal::from(open),
        high: Decimal::from(high),
        low: Decimal::from(low),
        close: Decimal::from(high),
        volume: Decimal::from(100),
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

#[test]
fn a_breakdown_needs_a_completed_close_and_volume() {
    let now = 12 * 3_600_000;
    let mut bars = vec![candle(100, 100, 100); 21];
    let mut trigger = candle(100, 100, 100);
    trigger.open_time = 11 * 3_600_000;
    trigger.close = Decimal::from(98);
    trigger.volume = Decimal::from(200);
    bars.push(trigger);
    assert!(breakdown_confirmed(&bars, now, 1.5));

    let mut wick = bars.clone();
    wick.last_mut().unwrap().close = Decimal::from(100);
    wick.last_mut().unwrap().low = Decimal::from(98);
    assert!(!breakdown_confirmed(&wick, now, 1.5));
}

#[test]
fn the_in_progress_bar_is_ignored() {
    let now = 12 * 3_600_000 + 1;
    let mut bars = vec![candle(100, 100, 100); 21];
    let mut open = candle(100, 100, 100);
    open.open_time = 12 * 3_600_000;
    open.close = Decimal::from(90);
    open.volume = Decimal::from(500);
    bars.push(open);
    assert!(!breakdown_confirmed(&bars, now, 1.5));
}

#[test]
fn thin_volume_does_not_confirm_a_breakdown() {
    let now = 12 * 3_600_000;
    let mut bars = vec![candle(100, 100, 100); 21];
    let mut trigger = candle(100, 100, 100);
    trigger.open_time = 11 * 3_600_000;
    trigger.close = Decimal::from(98);
    trigger.volume = Decimal::from(120);
    bars.push(trigger);
    assert!(!breakdown_confirmed(&bars, now, 1.5));
}

#[test]
fn a_short_history_has_no_prior_low() {
    let now = 12 * 3_600_000;
    let bars = vec![candle(100, 100, 100); 10];
    assert_eq!(prior_low(&bars, now, 20), None);
}
