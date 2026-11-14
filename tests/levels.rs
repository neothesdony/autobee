use autobees::agent::levels::{GateParams, parse_gate_params, reclaim_confirmed};
use autobees::agent::playbook_review::lower_lows;
use autobees::exchange::types::Candle;
use autobees::market::candles::FIFTEEN_MIN_MS;
use rust_decimal::Decimal;

#[test]
fn a_parameter_block_overrides_the_defaults() {
    let body = "---\n\
        selection.volume_bars: 12\n\
        selection.volume_ratio: 1.8\n\
        selection.require_range_reading: true\n\
        ---\n\
        ## selection\nx\n";
    let parsed = parse_gate_params(body).unwrap().unwrap();
    assert_eq!(parsed.volume_bars, 12);
    assert!((parsed.volume_ratio - 1.8).abs() < f64::EPSILON);
    assert!(parsed.require_range_reading);
}

#[test]
fn a_body_without_a_block_keeps_the_defaults() {
    assert!(
        parse_gate_params("## selection\nno numbers here\n")
            .unwrap()
            .is_none()
    );
    let defaults = GateParams::default();
    assert_eq!(defaults.volume_bars, 10);
    assert!((defaults.volume_ratio - 1.5).abs() < f64::EPSILON);
    assert!(!defaults.require_range_reading);
}

#[test]
fn a_misspelled_parameter_is_an_error_not_a_silent_default() {
    let body = "---\nselection.short_flor: 0.22\n---\n## selection\nx\n";
    let errors = parse_gate_params(body).unwrap_err();
    assert!(
        errors.iter().any(|e| e.contains("unknown parameter")),
        "{errors:?}"
    );
}

#[test]
fn an_out_of_range_parameter_is_an_error() {
    let body = "---\nselection.volume_ratio: 0.5\n---\n";
    assert!(parse_gate_params(body).is_err());
}

#[test]
fn the_retired_range_extreme_keys_parse_and_are_ignored() {
    // The active v10 body was approved with these keys; dropping them would
    // make every decision fall back to the defaults with a warning.
    let body = "---\n\
        selection.short_floor: 0.25\n\
        selection.chase_high: 0.80\n\
        selection.prior_low_bars: 20\n\
        selection.volume_bars: 10\n\
        ---\n\
        ## selection\nx\n";
    let parsed = parse_gate_params(body).unwrap().unwrap();
    assert_eq!(parsed.volume_bars, 10);
    assert!((parsed.volume_ratio - 1.5).abs() < f64::EPSILON);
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
fn the_tracked_v10_body_parses_to_the_remaining_numbers() {
    let body = std::fs::read_to_string("docs/playbook/v10.md").unwrap();
    let params = parse_gate_params(&body).unwrap().unwrap();
    assert_eq!(params.volume_bars, 10);
    assert!((params.volume_ratio - 1.5).abs() < f64::EPSILON);
    assert!(!params.require_range_reading);
}
