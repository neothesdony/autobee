//! The Queen's decision layer. Kept behind `AGENT_ENABLED` so the disabled
//! path initialises none of it.

pub mod attribution;
pub mod book;
pub mod brain;
pub mod correlation;
pub mod diagnose;
pub mod evolution;
pub mod evolution_runner;
pub mod execute;
pub mod fade;
pub mod flow;
pub mod guard;
pub mod labels;
pub mod levels;
pub mod r#loop;
pub mod memory;
pub mod metrics;
pub mod perception;
pub mod perception_state;
pub mod playbook;
pub mod playbook_drift;
pub mod playbook_review;
pub mod position_view;
pub mod protection;
pub mod questions;
pub mod readings;
pub mod recommend;
pub mod reconciler;
pub mod regime;
pub mod risk;
pub mod runtime;
pub mod sizing;
pub mod snapshot;
pub mod spend;
pub mod symbol;
pub mod tools;
pub mod triggers;
pub mod types;
pub mod validate;

pub use evolution_runner::{EvolutionConfig, EvolutionResult, EvolutionRunner, Triggers};
pub use r#loop::{DecisionMaker, LoopConfig, QueenLoop};
