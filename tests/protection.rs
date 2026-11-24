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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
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
        Decimal::ZERO,
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::TakeProfitWrongSide)
    );
}

/// The distance floor: a level one tick from the mark is a market close with
/// extra steps, so a stop or a target proposed inside the floor is refused.
#[test]
fn a_stop_inside_the_distance_floor_is_refused() {
    // Short at mark 83.7 with a floor of 1.0: the nearest legal stop is 84.7.
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(842, 1)),
        None,
        false,
        Decimal::from(1),
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::StopTooClose)
    );
}

#[test]
fn a_stop_outside_the_distance_floor_still_tightens() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(848, 1)),
        None,
        false,
        Decimal::from(1),
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn a_target_inside_the_distance_floor_is_refused() {
    // Short at mark 83.7 with a floor of 1.0: the nearest legal target is 82.7.
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        None,
        Some(Decimal::new(830, 1)),
        false,
        Decimal::from(1),
    );
    assert_eq!(
        decision,
        ProtectionDecision::Reject(ProtectionReject::TakeProfitTooClose)
    );
}

#[test]
fn a_target_outside_the_distance_floor_is_allowed() {
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        None,
        Some(Decimal::new(825, 1)),
        false,
        Decimal::from(1),
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}

#[test]
fn a_zero_floor_leaves_protection_unchanged() {
    // The floor is the only reason 84.2 would be refused; zero is the A/B
    // switch back to the old policy.
    let decision = check(
        &short(),
        Some(Decimal::new(837, 1)),
        FRESH,
        120,
        Some(Decimal::new(842, 1)),
        None,
        false,
        Decimal::ZERO,
    );
    assert_eq!(decision, ProtectionDecision::Allow);
}
