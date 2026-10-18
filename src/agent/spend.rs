use std::sync::Mutex;

use rust_decimal::Decimal;

/// Daily model spend, reset at UTC midnight. `usd_per_mtok == 0` means "price
/// unknown", so the cap cannot trip — set it to your provider's rate.
pub struct SpendTracker {
    cap: Decimal,
    usd_per_mtok: Decimal,
    state: Mutex<(String, Decimal)>,
}

impl SpendTracker {
    pub fn new(cap: Decimal, usd_per_mtok: Decimal) -> Self {
        Self {
            cap,
            usd_per_mtok,
            state: Mutex::new((today(), Decimal::ZERO)),
        }
    }

    pub fn charge(&self, input_tokens: u64, output_tokens: u64) -> Decimal {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.0 != today() {
            state.0 = today();
            state.1 = Decimal::ZERO;
        }
        let tokens = Decimal::from(input_tokens.saturating_add(output_tokens));
        let cost = tokens * self.usd_per_mtok / Decimal::from(1_000_000);
        state.1 += cost;
        cost
    }

    pub fn spent(&self) -> Decimal {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.0 != today() {
            state.0 = today();
            state.1 = Decimal::ZERO;
        }
        state.1
    }

    pub fn remaining(&self) -> Decimal {
        self.cap - self.spent()
    }
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}
