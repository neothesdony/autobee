mod common;

use autobees::agent::sizing::{profit_r, would_veto_close};
use autobees::agent::types::Action;
use common::positions::position_short;
use rust_decimal::Decimal;

#[test]
fn a_profit_short_of_one_r_cannot_be_closed_discretionarily() {
    let pos = position_short(
        Decimal::from(100),
        Decimal::from(102),
        Decimal::from(90),
        Decimal::ONE,
    );
    assert_eq!(
        profit_r(&pos, Decimal::new(998, 1)),
        Some(Decimal::new(1, 1))
    );
    assert!(would_veto_close(
        &pos,
        Decimal::new(998, 1),
        Action::Close,
        1.0,
        2,
        8
    ));
    assert!(!would_veto_close(
        &pos,
        Decimal::from(98),
        Action::Close,
        1.0,
        2,
        8
    ));
    assert!(!would_veto_close(
        &pos,
        Decimal::new(998, 1),
        Action::Trim,
        1.0,
        2,
        8
    ));
    assert!(!would_veto_close(
        &pos,
        Decimal::new(998, 1),
        Action::Close,
        1.0,
        8,
        8
    ));
    assert!(!would_veto_close(
        &pos,
        Decimal::new(1005, 1),
        Action::Close,
        1.0,
        2,
        8
    ));
}

#[test]
fn a_long_is_scored_from_its_own_risk() {
    let pos = common::positions::position_long(
        Decimal::from(100),
        Decimal::from(98),
        Decimal::from(110),
        Decimal::ONE,
    );
    assert_eq!(profit_r(&pos, Decimal::from(101)), Some(Decimal::new(5, 1)));
    assert_eq!(profit_r(&pos, Decimal::from(99)), Some(Decimal::new(-5, 1)));
}

#[test]
fn a_position_without_a_stop_has_no_r() {
    let mut pos = position_short(
        Decimal::from(100),
        Decimal::from(102),
        Decimal::from(90),
        Decimal::ONE,
    );
    pos.stop_px = None;
    assert_eq!(profit_r(&pos, Decimal::from(99)), None);
}
