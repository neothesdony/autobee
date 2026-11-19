//! Code-computed readings for the recommendation board.
//!
//! No model runs these. They are the engine's own arithmetic over completed
//! bars, carried so a card can state a structure reading the tape does not
//! already hold: the 1h lower-low run, the 15m reclaim, and the volume ratio
//! against the playbook's baseline.
//!
//! A reading is evidence for the Queen, never an instruction. It can inform a
//! card and the rationale; nothing in the execution path refuses a trade on
//! one.

use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub name: String,
    pub findings: String,
    pub numbers: HashMap<String, f64>,
    /// The coin this reading describes. Empty for an account-level reading.
    pub coin: String,
}
