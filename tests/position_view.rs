use std::collections::HashMap;

use autobees::agent::position_view::{view, view_all};
use autobees::exchange::types::Side;
use autobees::ledger::{Ledger, Position};
use rust_decimal::Decimal;

fn long() -> Position {
    Position {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        qty: Decimal::ONE,
        entry: Decimal::from(100),
        leverage: 5.0,
        stop_px: Some(Decimal::from(90)),
        take_profit_px: None,
    }
}

#[test]
fn a_mark_is_rendered_with_unrealised_and_stop_distance() {
    let view = view(&long(), Some(Decimal::from(110)));
    assert_eq!(view.mark, Some(Decimal::from(110)));
    assert_eq!(view.unrealised, Some(Decimal::from(10)));
    let pct = view.distance_to_stop_pct.expect("a stop has a distance");
    assert!((pct - 18.1818).abs() < 0.01, "got {pct}");
}

#[test]
fn a_missing_mark_is_null_not_zero() {
    let view = view(&long(), None);
    assert_eq!(view.mark, None);
    assert_eq!(view.unrealised, None);
    assert_eq!(view.distance_to_stop_pct, None);
}

#[test]
fn a_short_distance_is_measured_from_the_mark_up_to_the_stop() {
    let short = Position {
        side: Side::Short,
        qty: Decimal::from(-1),
        entry: Decimal::from(100),
        stop_px: Some(Decimal::from(110)),
        ..long()
    };
    let view = view(&short, Some(Decimal::from(90)));
    assert_eq!(view.unrealised, Some(Decimal::from(10)));
    let pct = view.distance_to_stop_pct.expect("a stop has a distance");
    assert!((pct - 22.2222).abs() < 0.01, "got {pct}");
}

#[test]
fn view_all_keys_by_symbol() {
    let mut ledger = Ledger::default();
    ledger.positions.insert("BTCUSDT".into(), long());
    let marks = HashMap::from([("BTCUSDT".to_string(), Decimal::from(110))]);
    let views = view_all(&ledger, &marks);
    assert_eq!(views["BTCUSDT"].mark, Some(Decimal::from(110)));
}
