use autobees::exchange::types::{Fill, Side};
use autobees::ledger::Ledger;
use rust_decimal::Decimal;

fn fill(side: Side, qty: &str, price: &str) -> Fill {
    Fill {
        symbol: "BTCUSDT".into(),
        side,
        qty: qty.parse().unwrap(),
        price: price.parse().unwrap(),
        fee: Decimal::ZERO,
        leverage: 5.0,
    }
}

fn long_position(qty: &str, entry: &str) -> Ledger {
    let mut ledger = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    ledger.apply_fill(&fill(Side::Long, qty, entry)).unwrap();
    ledger
}

#[test]
fn a_close_realises_pnl_and_empties_the_book() {
    let mut ledger = long_position("1", "100");

    ledger.apply_fill(&fill(Side::Short, "1", "110")).unwrap();

    assert!(ledger.positions.is_empty());
    assert_eq!(ledger.cash, Decimal::from(1_010));
}

/// A flip opens the new side at the fill's price. Carrying the old entry
/// forward would misprice every subsequent `PnL` calculation.
#[test]
fn a_flip_rebases_the_entry_price() {
    let mut ledger = long_position("1", "100");

    // Sell 2 against a long of 1: the long closes at 100 and a short of 1
    // opens at the fill price of 120.
    ledger.apply_fill(&fill(Side::Short, "2", "120")).unwrap();

    let pos = ledger.positions.get("BTCUSDT").unwrap();
    assert_eq!(pos.qty, Decimal::from(-1));
    assert_eq!(pos.side, Side::Short);
    assert_eq!(pos.entry, Decimal::from(120));
    // The closed long realised its $20 gain at the fill price of 120.
    assert_eq!(ledger.cash, Decimal::from(1_020));
}

/// A stop set for the old side is on the wrong side of the new one and would
/// exit the flipped position immediately.
#[test]
fn a_flip_clears_the_old_protective_levels() {
    let mut ledger = long_position("1", "100");
    ledger.positions.get_mut("BTCUSDT").unwrap().stop_px = Some(Decimal::from(90));
    ledger.positions.get_mut("BTCUSDT").unwrap().take_profit_px = Some(Decimal::from(120));

    ledger.apply_fill(&fill(Side::Short, "2", "120")).unwrap();

    let pos = ledger.positions.get("BTCUSDT").unwrap();
    assert_eq!(pos.stop_px, None);
    assert_eq!(pos.take_profit_px, None);
}

/// A partial close leaves the rest of the position open, at the same entry.
#[test]
fn a_partial_close_keeps_the_position_open() {
    let mut ledger = long_position("2", "100");

    ledger.apply_fill(&fill(Side::Short, "1", "110")).unwrap();

    let pos = ledger.positions.get("BTCUSDT").unwrap();
    assert_eq!(pos.qty, Decimal::ONE);
    assert_eq!(pos.entry, Decimal::from(100));
    assert_eq!(ledger.cash, Decimal::from(1_010));
}

/// The fee comes out of cash on every fill, in both directions.
#[test]
fn fees_reduce_cash_on_every_fill() {
    let mut ledger = Ledger {
        cash: Decimal::from(1_000),
        ..Ledger::default()
    };
    let mut f = fill(Side::Long, "1", "100");
    f.fee = Decimal::new(5, 1);
    ledger.apply_fill(&f).unwrap();
    assert_eq!(ledger.cash, Decimal::new(9995, 1));

    let mut f = fill(Side::Short, "1", "100");
    f.fee = Decimal::new(5, 1);
    ledger.apply_fill(&f).unwrap();
    // The close realises no PnL (100 into 100) and costs another 0.50.
    assert_eq!(ledger.cash, Decimal::new(9990, 1));
}

/// A protection write that changes nothing must say so: the journal is the
/// audit trail, and a row per no-op hold is noise a human cannot audit.
#[test]
fn set_protection_reports_whether_anything_moved() {
    use autobees::ledger::Position;

    let mut ledger = Ledger::default();
    ledger.positions.insert(
        "BTCUSDT".into(),
        Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: Decimal::from(100),
            leverage: 1.0,
            stop_px: Some(Decimal::from(90)),
            take_profit_px: Some(Decimal::from(120)),
        },
    );

    let change = ledger
        .set_protection("BTCUSDT", Some(Decimal::from(90)), Some(Decimal::from(120)))
        .unwrap();
    assert!(!change.changed, "the same levels are not a change");

    let change = ledger
        .set_protection("BTCUSDT", Some(Decimal::from(95)), None)
        .unwrap();
    assert!(change.changed);
    assert_eq!(change.old_stop, Some(Decimal::from(90)));
    assert_eq!(change.old_take_profit, Some(Decimal::from(120)));

    assert!(
        ledger
            .set_protection("NOPE", Some(Decimal::from(1)), None)
            .is_none()
    );
}
