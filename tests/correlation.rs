use std::collections::HashMap;

use autobees::agent::correlation::{
    CorrelationVeto, correlated_peer, pearson, returns_from_closes,
};
use autobees::exchange::types::Side;
use autobees::ledger::Position;
use rust_decimal::Decimal;

fn closes(values: &[i64]) -> Vec<Decimal> {
    values.iter().map(|v| Decimal::from(*v)).collect()
}

fn long(symbol: &str) -> Position {
    Position {
        symbol: symbol.into(),
        side: Side::Long,
        qty: Decimal::ONE,
        entry: Decimal::from(2_000),
        leverage: 5.0,
        stop_px: None,
        take_profit_px: None,
    }
}

#[test]
fn returns_are_relative_changes() {
    let returns = returns_from_closes(&closes(&[100, 110, 99])).unwrap();
    assert_eq!(returns.len(), 2);
    assert!((returns[0] - 0.1).abs() < 1e-12);
    assert!((returns[1] + 0.1).abs() < 1e-12);
}

#[test]
fn a_non_positive_close_is_unreadable() {
    assert!(returns_from_closes(&closes(&[100, 0, 90])).is_none());
}

#[test]
fn a_flat_series_has_no_defined_correlation() {
    let a = vec![0.0; 20];
    let b: Vec<f64> = (0..20).map(|i| f64::from(i) * 0.01).collect();
    assert!(pearson(&a, &b).is_none());
}

#[test]
fn a_perfectly_correlated_peer_is_refused() {
    let candidate = (0..20)
        .map(|i| (f64::from(i) * 0.01) - 0.1)
        .collect::<Vec<_>>();
    let peer = candidate
        .iter()
        .map(|value| value * 2.0)
        .collect::<Vec<_>>();
    let returns = HashMap::from([
        ("BTCUSDT".to_string(), candidate),
        ("ETHUSDT".to_string(), peer),
    ]);
    let positions = HashMap::from([("ETHUSDT".to_string(), long("ETHUSDT"))]);
    assert_eq!(
        correlated_peer(&returns, &positions, "BTCUSDT", Side::Long),
        CorrelationVeto::Correlated("ETHUSDT".into())
    );
}

#[test]
fn an_opposite_side_peer_is_not_counted() {
    let candidate = (0..20).map(|i| f64::from(i) * 0.01).collect::<Vec<_>>();
    let mut position = long("ETHUSDT");
    position.side = Side::Short;
    let returns = HashMap::from([("BTCUSDT".to_string(), candidate)]);
    let positions = HashMap::from([("ETHUSDT".to_string(), position)]);
    assert_eq!(
        correlated_peer(&returns, &positions, "BTCUSDT", Side::Long),
        CorrelationVeto::Clear
    );
}

#[test]
fn a_missing_peer_series_is_unreadable() {
    let candidate = (0..20).map(|i| f64::from(i) * 0.01).collect::<Vec<_>>();
    let returns = HashMap::from([("BTCUSDT".to_string(), candidate)]);
    let positions = HashMap::from([("ETHUSDT".to_string(), long("ETHUSDT"))]);
    assert!(matches!(
        correlated_peer(&returns, &positions, "BTCUSDT", Side::Long),
        CorrelationVeto::Unreadable(_)
    ));
}
