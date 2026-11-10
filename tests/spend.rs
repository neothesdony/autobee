use autobees::agent::spend::SpendTracker;
use rust_decimal::Decimal;

#[test]
fn charges_tokens_and_trips_the_cap() {
    let spend = SpendTracker::new(Decimal::from(1), Decimal::from(1), Decimal::from(1));
    assert_eq!(spend.remaining(), Decimal::from(1));

    spend.charge(1_000_000, 0);
    assert_eq!(spend.spent(), Decimal::from(1));
    assert!(spend.remaining() <= Decimal::ZERO);
}

#[test]
fn unknown_price_keeps_the_cap_inert() {
    let spend = SpendTracker::new(Decimal::from(2), Decimal::ZERO, Decimal::ZERO);
    spend.charge(10_000_000, 10_000_000);
    assert_eq!(spend.spent(), Decimal::ZERO);
    assert_eq!(spend.remaining(), Decimal::from(2));
}

#[test]
fn bills_input_and_output_at_their_own_rates() {
    // in $1/M, out $2/M: 1M in + 1M out = $1 + $2 = $3
    let spend = SpendTracker::new(Decimal::from(10), Decimal::from(1), Decimal::from(2));
    let cost = spend.charge(1_000_000, 1_000_000);
    assert_eq!(cost, Decimal::from(3));
    assert_eq!(spend.spent(), Decimal::from(3));
    assert_eq!(spend.tokens(), 2_000_000);
}

/// A restart must not hand back a fresh daily cap while yesterday's spend is
/// still real. The counter is restored from the same SQLite file as the rest
/// of the engine's state.
#[test]
fn spend_is_restored_from_memory_after_a_restart() {
    use std::sync::Arc;

    use autobees::agent::memory::Memory;

    let memory = Arc::new(Memory::in_memory().unwrap());
    let first = SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE)
        .with_persistence(memory.clone());
    first.charge(1_000_000, 0);
    let spent = first.spent();
    assert_eq!(spent, Decimal::ONE);
    drop(first);

    let second =
        SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE).with_persistence(memory);
    assert_eq!(second.spent(), spent);
    assert_eq!(second.remaining(), Decimal::from(10) - spent);
    assert_eq!(second.tokens(), 1_000_000);
}
