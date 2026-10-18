use crate::agent::memory::Memory;
use crate::agent::types::QueenDecision;

/// Deterministic replay: the same transcript writes the same decision rows.
pub fn run_transcript(memory: &Memory, transcript: &[QueenDecision]) -> rusqlite::Result<()> {
    for decision in transcript {
        memory.record_decision(decision)?;
    }
    Ok(())
}
