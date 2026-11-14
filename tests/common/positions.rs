//! Position fixtures shared by the exit tests.

// Compiled into every integration test that declares `mod common`, so each
// binary sees only the helpers it uses.
#![allow(dead_code)]

use autobees::exchange::types::Side;
use autobees::ledger::Position;
use rust_decimal::Decimal;

#[must_use]
pub fn position_short(
    entry: Decimal,
    stop: Decimal,
    take_profit: Decimal,
    qty: Decimal,
) -> Position {
    Position {
        symbol: "BTCUSDT".into(),
        side: Side::Short,
        // The ledger stores a short's quantity negative; the guard reads the
        // sign to decide which side of the mark protects the position.
        qty: -qty,
        entry,
        leverage: 5.0,
        stop_px: Some(stop),
        take_profit_px: Some(take_profit),
    }
}

#[must_use]
pub fn position_long(
    entry: Decimal,
    stop: Decimal,
    take_profit: Decimal,
    qty: Decimal,
) -> Position {
    Position {
        symbol: "BTCUSDT".into(),
        side: Side::Long,
        qty,
        entry,
        leverage: 5.0,
        stop_px: Some(stop),
        take_profit_px: Some(take_profit),
    }
}
