use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;

use crate::agent::memory::Memory;

/// Daily model spend, reset at UTC midnight. Input and output tokens are billed
/// at separate rates (`usd_per_mtok_in` / `usd_per_mtok_out`); a rate of `0`
/// means "price unknown" for that side, so the cap cannot trip.
pub struct SpendTracker {
    cap: Decimal,
    usd_per_mtok_in: Decimal,
    usd_per_mtok_out: Decimal,
    state: Mutex<SpendState>,
    /// When set, the day's counter is written to the engine's SQLite so a
    /// restart does not hand back a fresh cap.
    persist: Option<Arc<Memory>>,
}

struct SpendState {
    day: String,
    cost: Decimal,
    tokens: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SpendSnapshot {
    cost: Decimal,
    tokens: u64,
}

impl SpendTracker {
    pub fn new(cap: Decimal, usd_per_mtok_in: Decimal, usd_per_mtok_out: Decimal) -> Self {
        Self {
            cap,
            usd_per_mtok_in,
            usd_per_mtok_out,
            state: Mutex::new(SpendState {
                day: today(),
                cost: Decimal::ZERO,
                tokens: 0,
            }),
            persist: None,
        }
    }

    /// Restore today's counter from `memory` and persist every later charge
    /// there. A restart at 23:59 keeps yesterday's number until midnight,
    /// then the roll starts a clean day keyed by the new date.
    #[must_use]
    pub fn with_persistence(mut self, memory: Arc<Memory>) -> Self {
        let key = format!("spend:{}", today());
        if let Ok(Some(saved)) = memory.meta(&key) {
            if let Ok(snapshot) = serde_json::from_str::<SpendSnapshot>(&saved) {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.cost = snapshot.cost;
                state.tokens = snapshot.tokens;
            }
        }
        self.persist = Some(memory);
        self
    }

    /// True when the cap cannot be enforced because a token price is missing.
    /// A silently inert cap reads as "spend is under control" on a dashboard
    /// that shows `spend_today: 0` next to a six-figure token count, so the
    /// condition is surfaced rather than hidden.
    pub fn is_unpriced(&self) -> bool {
        self.usd_per_mtok_in.is_zero() || self.usd_per_mtok_out.is_zero()
    }

    pub fn charge(&self, input_tokens: u64, output_tokens: u64) -> Decimal {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.roll(&mut state);
        let cost = (Decimal::from(input_tokens) * self.usd_per_mtok_in
            + Decimal::from(output_tokens) * self.usd_per_mtok_out)
            / Decimal::from(1_000_000);
        state.cost += cost;
        state.tokens = state
            .tokens
            .saturating_add(input_tokens.saturating_add(output_tokens));
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            input_tokens,
            output_tokens,
            cost = %cost,
            spent_today = %state.cost,
            tokens_today = state.tokens,
            "spend charged"
        );
        self.save(&state);
        cost
    }

    pub fn spent(&self) -> Decimal {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.roll(&mut state);
        state.cost
    }

    pub fn tokens(&self) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.roll(&mut state);
        state.tokens
    }

    pub fn remaining(&self) -> Decimal {
        self.cap - self.spent()
    }

    pub fn cap(&self) -> Decimal {
        self.cap
    }

    fn roll(&self, state: &mut SpendState) {
        let today = today();
        if state.day != today {
            state.day = today;
            state.cost = Decimal::ZERO;
            state.tokens = 0;
            self.save(state);
        }
    }

    fn save(&self, state: &SpendState) {
        let Some(memory) = &self.persist else {
            return;
        };
        let Ok(json) = serde_json::to_string(&SpendSnapshot {
            cost: state.cost,
            tokens: state.tokens,
        }) else {
            return;
        };
        if let Err(err) = memory.set_meta(&format!("spend:{}", state.day), &json) {
            tracing::warn!("daily spend not persisted: {err}");
        }
    }

    /// Move the tracker to another date, as the UTC rollover would. Test-only:
    /// the real clock is the only thing that advances a day in production.
    #[cfg(test)]
    pub fn force_day(&self, day: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.day != day {
            state.day = day.to_string();
            state.cost = Decimal::ZERO;
            state.tokens = 0;
            self.save(&state);
        }
    }
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::{SpendTracker, today};
    use rust_decimal::Decimal;
    use std::sync::Arc;

    #[test]
    fn the_day_roll_resets_and_persists_zero() {
        let memory = Arc::new(crate::agent::memory::Memory::in_memory().unwrap());
        let tracker = SpendTracker::new(Decimal::from(10), Decimal::ONE, Decimal::ONE)
            .with_persistence(memory.clone());
        tracker.charge(1_000_000, 0);

        tracker.force_day("2030-01-01");

        let saved = memory
            .meta("spend:2030-01-01")
            .unwrap()
            .expect("the roll persisted");
        assert!(saved.contains("\"tokens\":0"), "saved: {saved}");
        // The real day's row is still there until the tracker reads the
        // clock again.
        assert!(
            memory
                .meta(&format!("spend:{}", today()))
                .unwrap()
                .is_some()
        );
        assert_eq!(tracker.spent(), Decimal::ZERO);
    }
}
