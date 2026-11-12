use autobees::agent::levels::{
    GateParams, breakdown_confirmed, parse_gate_params, prior_low, reclaim_confirmed,
};
use autobees::agent::playbook_review::lower_lows;
use autobees::exchange::types::Candle;
use autobees::market::candles::FIFTEEN_MIN_MS;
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

fn params() -> GateParams {
    GateParams::default()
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
    assert!(breakdown_confirmed(&bars, now, &params()));

    let mut wick = bars.clone();
    wick.last_mut().unwrap().close = Decimal::from(100);
    wick.last_mut().unwrap().low = Decimal::from(98);
    assert!(!breakdown_confirmed(&wick, now, &params()));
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
    assert!(!breakdown_confirmed(&bars, now, &params()));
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
    assert!(!breakdown_confirmed(&bars, now, &params()));
}

#[test]
fn a_short_history_has_no_prior_low() {
    let now = 12 * 3_600_000;
    let bars = vec![candle(100, 100, 100); 10];
    assert_eq!(prior_low(&bars, now, 20), None);
}

#[test]
fn a_parameter_block_overrides_the_defaults() {
    let body = "---\n\
        selection.short_floor: 0.22\n\
        selection.prior_low_bars: 30\n\
        selection.volume_bars: 12\n\
        selection.volume_ratio: 1.8\n\
        selection.chase_high: 0.75\n\
        selection.require_range_reading: true\n\
        ---\n\
        ## selection\nx\n";
    let parsed = parse_gate_params(body).unwrap().unwrap();
    assert!((parsed.short_floor - 0.22).abs() < f64::EPSILON);
    assert_eq!(parsed.prior_low_bars, 30);
    assert_eq!(parsed.volume_bars, 12);
    assert!((parsed.volume_ratio - 1.8).abs() < f64::EPSILON);
    assert!((parsed.chase_high - 0.75).abs() < f64::EPSILON);
    assert!(parsed.require_range_reading);
}

#[test]
fn a_body_without_a_block_keeps_the_defaults() {
    assert!(parse_gate_params("## selection\nno numbers here\n").unwrap().is_none());
    let defaults = GateParams::default();
    assert!((defaults.short_floor - 0.25).abs() < f64::EPSILON);
    assert!((defaults.volume_ratio - 1.5).abs() < f64::EPSILON);
}

#[test]
fn a_misspelled_parameter_is_an_error_not_a_silent_default() {
    let body = "---\nselection.short_flor: 0.22\n---\n## selection\nx\n";
    let errors = parse_gate_params(body).unwrap_err();
    assert!(errors.iter().any(|e| e.contains("unknown parameter")), "{errors:?}");
}

#[test]
fn an_out_of_range_parameter_is_an_error() {
    let body = "---\nselection.short_floor: 1.5\n---\n";
    assert!(parse_gate_params(body).is_err());
}

fn bar_15m(open_time: i64, low: i64, close: i64, volume: i64) -> Candle {
    Candle {
        open_time,
        open: Decimal::from(close),
        high: Decimal::from(close.max(low)),
        low: Decimal::from(low),
        close: Decimal::from(close),
        volume: Decimal::from(volume),
        quote_volume: Decimal::ZERO,
        taker_buy_quote_volume: Decimal::ZERO,
    }
}

/// A rising 15m series whose last bar closes on its high on 2x volume.
fn reclaim_series(last_volume: i64, last_close: i64) -> Vec<Candle> {
    (0..40)
        .map(|i| {
            let volume = if i == 39 { last_volume } else { 100 };
            let close = if i == 39 { last_close } else { 100 + i };
            bar_15m(i * FIFTEEN_MIN_MS, 100 + i, close, volume)
        })
        .collect()
}

#[test]
fn a_15m_reclaim_needs_higher_lows_ema_reclaim_and_volume() {
    let now = 40 * FIFTEEN_MIN_MS;
    let bars = reclaim_series(200, 139);
    let params = GateParams::default();
    assert!(reclaim_confirmed(&bars, now, &params));
}

#[test]
fn a_15m_reclaim_without_volume_is_not_confirmed() {
    let now = 40 * FIFTEEN_MIN_MS;
    let bars = reclaim_series(120, 139);
    let params = GateParams::default();
    assert!(!reclaim_confirmed(&bars, now, &params));
}

#[test]
fn a_15m_reclaim_below_the_ema_is_not_confirmed() {
    let now = 40 * FIFTEEN_MIN_MS;
    let bars = reclaim_series(200, 100);
    let params = GateParams::default();
    assert!(!reclaim_confirmed(&bars, now, &params));
}

#[test]
fn a_15m_reclaim_on_short_history_fails_closed() {
    let now = 40 * FIFTEEN_MIN_MS;
    let bars = reclaim_series(200, 139);
    // Ten completed bars is not enough to read a 20-bar EMA.
    assert!(!reclaim_confirmed(&bars[..10], now, &GateParams::default()));
}

#[test]
fn lower_lows_counts_the_trailing_run() {
    let candles = vec![
        bar_15m(0, 100, 100, 100),
        bar_15m(1, 130, 130, 100),
        bar_15m(2, 120, 120, 100),
        bar_15m(3, 110, 110, 100),
    ];
    assert_eq!(lower_lows(&candles), 2);
}

#[test]
fn the_tracked_v10_body_parses_to_the_v9_numbers() {
    let body = std::fs::read_to_string("docs/playbook/v10.md").unwrap();
    let params = parse_gate_params(&body).unwrap().unwrap();
    assert!((params.short_floor - 0.25).abs() < f64::EPSILON);
    assert!((params.chase_high - 0.80).abs() < f64::EPSILON);
    assert_eq!(params.prior_low_bars, 20);
    assert_eq!(params.volume_bars, 10);
    assert!((params.volume_ratio - 1.5).abs() < f64::EPSILON);
    assert!(!params.require_range_reading);
}
