//! The Queen's decision layer. Kept behind `AGENT_ENABLED` so the disabled
//! path initialises none of it.

pub mod attribution;
pub mod book;
pub mod brain;
pub mod channels;
pub mod diagnose;
pub mod evolution;
pub mod evolution_engine;
pub mod execute;
pub mod execution_engine;
pub mod flow;
pub mod guard;
pub mod guard_runner;
pub mod ledger_store;
pub mod levels;
pub mod r#loop;
pub mod memory;
pub mod metrics;
pub mod perception;
pub mod perception_gate;
pub mod perception_state;
pub mod playbook;
pub mod playbook_review;
pub mod position_view;
pub mod promotion_gate;
pub mod protection;
pub mod questions;
pub mod reconciler;
pub mod risk;
pub mod runtime;
pub mod scan;
pub mod sizing;
pub mod spend;
pub mod tools;
pub mod triggers;
pub mod types;
pub mod validate;
pub mod workers;

pub use r#loop::{DecisionMaker, LoopConfig, QueenLoop};
