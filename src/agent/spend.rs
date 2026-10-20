use std::sync::Mutex;

use rust_decimal::Decimal;

/// Daily model spend, reset at UTC midnight. Input and output tokens are billed
/// at separate rates (`usd_per_mtok_in` / `usd_per_mtok_out`); a rate of `0`
/// means "price unknown" for that side, so the cap cannot trip.
pub struct SpendTracker {
    cap: Decimal,
    usd_per_mtok_in: Decimal,
    usd_per_mtok_out: Decimal,
    state: Mutex<(String, Decimal, u64)>,
}

impl SpendTracker {
    pub fn new(cap: Decimal, usd_per_mtok_in: Decimal, usd_per_mtok_out: Decimal) -> Self {
        Self {
            cap,
            usd_per_mtok_in,
            usd_per_mtok_out,
            state: Mutex::new((today(), Decimal::ZERO, 0)),
        }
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
        roll(&mut state);
        let cost = (Decimal::from(input_tokens) * self.usd_per_mtok_in
            + Decimal::from(output_tokens) * self.usd_per_mtok_out)
            / Decimal::from(1_000_000);
        state.1 += cost;
        state.2 = state
            .2
            .saturating_add(input_tokens.saturating_add(output_tokens));
        cost
    }

    pub fn spent(&self) -> Decimal {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        roll(&mut state);
        state.1
    }

    pub fn tokens(&self) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        roll(&mut state);
        state.2
    }

    pub fn remaining(&self) -> Decimal {
        self.cap - self.spent()
    }

    pub fn cap(&self) -> Decimal {
        self.cap
    }
}

fn roll(state: &mut (String, Decimal, u64)) {
    if state.0 != today() {
        state.0 = today();
        state.1 = Decimal::ZERO;
        state.2 = 0;
    }
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}
