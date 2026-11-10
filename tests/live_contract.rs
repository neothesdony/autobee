//! The venue contract: what the engine must be able to learn from a live
//! account, and what paper must promise instead.

use std::collections::HashMap;

use autobees::exchange::types::{Executor, Side, VenueAccount, VenuePosition};
use autobees::exec::SimExecutor;
use autobees::ledger::Ledger;
use rust_decimal::Decimal;

fn position(
    symbol: &str,
    side: Side,
    qty: Decimal,
    entry: Decimal,
    stop_px: Option<Decimal>,
) -> VenuePosition {
    VenuePosition {
        symbol: symbol.into(),
        side,
        qty,
        entry,
        leverage: 5.0,
        stop_px,
        take_profit_px: None,
    }
}

/// A restart in live mode must adopt the venue's position and the stop that is
/// actually resting, not an empty book with the engine's starting cash.
#[test]
fn the_local_book_is_rebuilt_from_the_venue() {
    let account = VenueAccount {
        wallet: Decimal::from(480),
        equity: Decimal::from(500),
        positions: vec![position(
            "ETHUSDT",
            Side::Short,
            Decimal::from(2),
            Decimal::from(2500),
            Some(Decimal::from(2700)),
        )],
        orphan_orders: Vec::new(),
    };

    let ledger = Ledger::from_account(&account);

    assert_eq!(ledger.cash, Decimal::from(480));
    let eth = ledger
        .positions
        .get("ETHUSDT")
        .expect("venue position adopted");
    assert_eq!(eth.side, Side::Short);
    // The ledger's quantity is signed: a short is negative.
    assert_eq!(eth.qty, Decimal::from(-2));
    assert_eq!(eth.entry, Decimal::from(2500));
    assert_eq!(eth.stop_px, Some(Decimal::from(2700)));
    // 2 x 2500 at 5x is 1000 of margin.
    assert_eq!(ledger.margin_used, Decimal::from(1000));
}

/// A venue account with no positions must produce a flat book, not a stale
/// one: the venue is the authority on what was closed while the engine was
/// down.
#[test]
fn an_empty_venue_account_flattens_the_book() {
    let account = VenueAccount {
        wallet: Decimal::from(512),
        equity: Decimal::from(512),
        positions: Vec::new(),
        orphan_orders: vec!["BTCUSDT".into()],
    };

    let ledger = Ledger::from_account(&account);

    assert!(ledger.positions.is_empty());
    assert_eq!(ledger.margin_used, Decimal::ZERO);
    assert_eq!(ledger.equity(&HashMap::new()), Decimal::from(512));
}

/// Paper has no venue. Everything the live path asks the executor for must be
/// an honest no-op rather than an error that would be mistaken for a failure.
#[tokio::test]
async fn paper_promises_no_venue_and_keeps_that_promise() {
    let sim = SimExecutor::new(HashMap::new());

    assert!(!sim.has_venue());
    assert!(sim.account().await.unwrap().is_none());
    assert!(
        sim.sync_protection(
            "BTCUSDT",
            Side::Long,
            Decimal::from(1),
            Some(Decimal::from(1)),
            None
        )
        .await
        .is_ok()
    );
    assert_eq!(sim.funding_since(0).await.unwrap(), Decimal::ZERO);
    sim.ensure_tradeable().await.unwrap();
}
