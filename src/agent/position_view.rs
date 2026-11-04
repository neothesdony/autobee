//! Model-facing position rows. The mark is the only price the Queen can act
//! on; a missing mark is `None`, never zero.

use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;

use crate::exchange::types::Side;
use crate::ledger::{Ledger, Position};

#[derive(Debug, Clone, Serialize)]
pub struct PositionView {
    pub symbol: String,
    pub side: Side,
    pub qty: Decimal,
    pub entry: Decimal,
    pub leverage: f64,
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
    pub mark: Option<Decimal>,
    pub unrealised: Option<Decimal>,
    /// Percent from the mark to the stop, on the side that would lose money.
    /// `None` when there is no mark or no stop.
    pub distance_to_stop_pct: Option<f64>,
}

pub fn view(position: &Position, mark: Option<Decimal>) -> PositionView {
    let unrealised = mark.map(|mark| (mark - position.entry) * position.qty);
    let distance_to_stop_pct = match (mark, position.stop_px) {
        (Some(mark), Some(stop)) if !mark.is_zero() => {
            let away = match position.side {
                Side::Long => mark - stop,
                Side::Short => stop - mark,
            };
            (away / mark * Decimal::from(100)).to_f64()
        }
        _ => None,
    };
    PositionView {
        symbol: position.symbol.clone(),
        side: position.side,
        qty: position.qty,
        entry: position.entry,
        leverage: position.leverage,
        stop_px: position.stop_px,
        take_profit_px: position.take_profit_px,
        mark,
        unrealised,
        distance_to_stop_pct,
    }
}

pub fn view_all<S: std::hash::BuildHasher>(
    ledger: &Ledger,
    marks: &HashMap<String, Decimal, S>,
) -> HashMap<String, PositionView> {
    ledger
        .positions
        .iter()
        .map(|(symbol, position)| {
            let view = view(position, marks.get(symbol).copied());
            (symbol.clone(), view)
        })
        .collect()
}
