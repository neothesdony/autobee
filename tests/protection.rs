use autobees::agent::protection::{ProtectionDecision, ProtectionReject, check};
use autobees::exchange::types::Side;
use autobees::ledger::Position;
use rust_decimal::Decimal;

fn short() -> Position {
    Position {
        symbol: "HYPEUSDT".into(),
        side: Side::Short,
        qty: Decimal::new(-59, 2),
        entry: Decimal::new(84665, 3),
        leverage: 5.0,
        stop_px: Some(Decimal::new(865, 1)),
        take_profit_px: Some(Decimal::new(83, 0)),
    }
}

const FRESH: u64 = 10;

#[test]
fn a_wider_stop_is_refused() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(88, 0)),
        Some(Decimal::new(84, 0)),
        false,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::WidensRisk)
    );
}

#[test]
fn a_stop_on_the_wrong_side_is_refused() {
    // A short's stop must sit above the mark; 80 is below 83.7.
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(80, 0)),
        None,
        false,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::WrongSide)
    );
}

#[test]
fn a_tighter_stop_on_the_correct_side_is_allowed() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::from(84)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn an_unchanged_request_is_a_no_op() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(865, 1)),
        Some(Decimal::from(83)),
        false,
    );
    assert_eq!(decision, ProtectionDecision::NoChange);
}

#[test]
fn a_missing_mark_refuses_a_change() {
    let decision = check(
        &short(),
        None,
        FRESH,
        120,
        Some(Decimal::from(84)),
        None,
        false,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::MarkMissing)
    );
}

#[test]
fn a_stale_mark_refuses_a_change() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        121,
        120,
        Some(Decimal::from(84)),
        None,
        false,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::MarkStale)
    );
}

#[test]
fn a_stop_that_only_adds_protection_is_allowed_when_none_existed() {
    let mut bare = short();
    bare.stop_px = None;
    let decision = check(
        &bare,
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(85, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn a_legacy_wrong_side_stop_can_be_corrected() {
    let mut legacy = short();
    // Below the mark, which is the wrong side for a short: this is a broken
    // legacy level, not a risk the gate should preserve.
    legacy.stop_px = Some(Decimal::from(80));
    let decision = check(
        &legacy,
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(85, 0)),
        None,
        false,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn a_take_profit_on_the_wrong_side_is_refused() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        None,
        Some(Decimal::from(90)),
        false,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::TakeProfitWrongSide)
    );
}
