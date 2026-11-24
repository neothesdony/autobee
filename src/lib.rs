#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    clippy::module_name_repetitions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::unreadable_literal,
    clippy::doc_markdown,
    dead_code
)]

pub mod agent;
pub mod alerts;
pub mod archive;
pub mod config;
pub mod db;
pub mod events;
pub mod exchange;
pub mod exec;
pub mod ledger;
pub mod market;
pub mod redact;
pub mod replay;
pub mod server;
pub mod snapshot;
pub mod strategy;
pub mod supervise;
