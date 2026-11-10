use autobees::agent::risk::risk_at_stop;
use autobees::agent::types::Side;
use rust_decimal::Decimal;

#[test]
fn long_risk_is_distance_times_quantity() {
    // notional 100 at mark 100 -> qty 1; stop 99 -> loss 1.
    assert_eq!(
        risk_at_stop(
            Decimal::from(100),
            Decimal::from(100),
            Decimal::from(99),
            Side::Long
        ),
        Some(Decimal::ONE)
    );
}

#[test]
fn short_risk_is_distance_times_quantity() {
    assert_eq!(
        risk_at_stop(
            Decimal::from(100),
            Decimal::from(100),
            Decimal::from(101),
            Side::Short
        ),
        Some(Decimal::ONE)
    );
}

#[test]
fn wrong_side_stop_is_none() {
    assert_eq!(
        risk_at_stop(
            Decimal::from(100),
            Decimal::from(100),
            Decimal::from(101),
            Side::Long
        ),
        None
    );
}
