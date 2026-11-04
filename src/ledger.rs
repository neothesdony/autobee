use std::collections::HashMap;

use rust_decimal::Decimal;
use rust_decimal::prelude::Signed;
use serde::{Deserialize, Serialize};

use crate::exchange::types::{Fill, Side, VenueAccount};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Position {
    pub symbol: String,
    pub side: Side,
    /// Signed quantity: positive long, negative short.
    pub qty: Decimal,
    pub entry: Decimal,
    pub leverage: f64,
    pub stop_px: Option<Decimal>,
    pub take_profit_px: Option<Decimal>,
}

/// What a `set_protection` call did: whether either level moved, and the
/// levels it replaced. The caller journals a real change and stays silent on
/// a repeated one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectionChange {
    pub changed: bool,
    pub old_stop: Option<Decimal>,
    pub old_take_profit: Option<Decimal>,
}

impl Position {
    pub fn notional(&self, mark: Decimal) -> Decimal {
        self.qty.abs() * mark
    }
    pub fn unrealised(&self, mark: Decimal) -> Decimal {
        (mark - self.entry) * self.qty
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ledger {
    /// Realised cash. Starts at the account's starting balance in paper.
    pub cash: Decimal,
    /// Isolated margin committed to open positions.
    pub margin_used: Decimal,
    pub positions: HashMap<String, Position>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LedgerError {
    #[error("position not found: {0}")]
    PositionNotFound(String),
    #[error("reduce-only fill exceeds position size")]
    ReduceOnlyExceedsPosition,
}

impl Ledger {
    /// Build the book from the venue's own account.
    ///
    /// Realised cash is the wallet balance with the unrealised part taken back
    /// out, because `equity` is `cash + unrealised`. Protective levels come
    /// from the orders that are actually resting, so a restart never invents a
    /// protection that is not there or drops one that is.
    pub fn from_account(account: &VenueAccount) -> Self {
        let positions = account
            .positions
            .iter()
            .map(|p| {
                (
                    p.symbol.clone(),
                    Position {
                        symbol: p.symbol.clone(),
                        side: p.side,
                        qty: if p.side == Side::Long { p.qty } else { -p.qty },
                        entry: p.entry,
                        leverage: p.leverage,
                        stop_px: p.stop_px,
                        take_profit_px: p.take_profit_px,
                    },
                )
            })
            .collect();
        let mut ledger = Self {
            cash: account.realised_cash(),
            margin_used: Decimal::ZERO,
            positions,
        };
        ledger.reindex_margin();
        ledger
    }

    /// Recount the margin committed to open positions.
    pub fn reindex_margin(&mut self) {
        self.margin_used = self
            .positions
            .values()
            .map(|p| {
                let lev = Decimal::try_from(p.leverage).unwrap_or(Decimal::ONE);
                if lev.is_zero() {
                    p.entry * p.qty.abs()
                } else {
                    p.entry * p.qty.abs() / lev
                }
            })
            .sum();
    }

    pub fn equity(&self, marks: &HashMap<String, Decimal>) -> Decimal {
        let up: Decimal = self
            .positions
            .values()
            .map(|p| {
                marks
                    .get(&p.symbol)
                    .map_or(Decimal::ZERO, |m| p.unrealised(*m))
            })
            .sum();
        self.cash + up
    }

    pub fn free_margin(&self, marks: &HashMap<String, Decimal>) -> Decimal {
        self.equity(marks) - self.margin_used
    }

    /// Update a position's protective levels. `None` leaves the existing level
    /// untouched, so a trailing-stop update does not clear the take profit.
    /// Returns `None` when the symbol has no open position, and otherwise
    /// reports whether either level actually moved, with the old values, so
    /// the caller can journal a real change instead of a repeated hold.
    pub fn set_protection(
        &mut self,
        symbol: &str,
        stop_px: Option<Decimal>,
        take_profit_px: Option<Decimal>,
    ) -> Option<ProtectionChange> {
        let pos = self.positions.get_mut(symbol)?;
        let old_stop = pos.stop_px;
        let old_take_profit = pos.take_profit_px;
        if stop_px.is_some() {
            pos.stop_px = stop_px;
        }
        if take_profit_px.is_some() {
            pos.take_profit_px = take_profit_px;
        }
        Some(ProtectionChange {
            changed: pos.stop_px != old_stop || pos.take_profit_px != old_take_profit,
            old_stop,
            old_take_profit,
        })
    }

    /// Apply a signed fill: open/add/reduce/flip fall out of signed quantity.
    #[allow(clippy::unnecessary_wraps)]
    pub fn apply_fill(&mut self, fill: &Fill) -> Result<(), LedgerError> {
        let signed = fill.side.signum() * fill.qty;
        let mut remove = false;
        self.cash -= fill.fee;

        if let Some(pos) = self.positions.get_mut(&fill.symbol) {
            let old_qty = pos.qty;
            let new_qty = old_qty + signed;

            if old_qty.signum() == signed.signum() {
                // Add: weighted-average entry.
                let total = old_qty.abs() + fill.qty;
                if !total.is_zero() {
                    pos.entry = (pos.entry * old_qty.abs() + fill.price * fill.qty) / total;
                }
            } else {
                // Reduction or flip: realise PnL on the closed portion.
                let close_qty = fill.qty.min(old_qty.abs());
                self.cash += (fill.price - pos.entry) * close_qty * old_qty.signum();
            }

            if new_qty.is_zero() {
                remove = true;
            } else {
                // A fill that crosses zero flips the position. The new side
                // opened at this fill's price, and the old side's protective
                // levels do not carry over: a stop set for the long is on the
                // wrong side of a short and would exit the new position
                // immediately.
                let flipped = old_qty.signum() != new_qty.signum();
                pos.qty = new_qty;
                pos.side = if new_qty.is_sign_positive() {
                    Side::Long
                } else {
                    Side::Short
                };
                if flipped {
                    pos.entry = fill.price;
                    pos.stop_px = None;
                    pos.take_profit_px = None;
                    pos.leverage = fill.leverage;
                }
            }
        } else {
            let pos = Position {
                symbol: fill.symbol.clone(),
                side: fill.side,
                qty: signed,
                entry: fill.price,
                leverage: fill.leverage,
                stop_px: None,
                take_profit_px: None,
            };
            self.positions.insert(fill.symbol.clone(), pos);
        }

        if remove {
            self.positions.remove(&fill.symbol);
        }

        self.margin_used = Decimal::ZERO;
        self.reindex_margin();
        Ok(())
    }
}
