# Wallet Parity Accounting Fix Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop `unbooked_pnl` from reporting wallet movements the book can already explain (funding, entry commission), and stop sub-tick entry-price precision from being logged as a reconciliation.

**Architecture:** Book each wallet source at the point it occurs — funding in `LiveReconciler::reconcile`, the live entry commission in the open branch of `execute.rs` — and keep the wallet-parity check as a pure safety net for genuinely unexplained cash. Make the reconcile entry/stop/take-profit comparison tolerant to the venue's own reported precision so it only fires on real disagreement.

**Tech Stack:** Rust 2024, tokio, `rust_decimal`, `rusqlite`, `async-trait` (dev tests use `#[tokio::test]`).

**Spec:** This plan's [Problem](#problem-spec) section (self-contained; there is no separate design doc).

## Global Constraints

- Edition 2024, `rust-version = 1.85`.
- Lints: `unsafe_code = "warn"`; clippy `all` + `pedantic` on `warn`. Do not add `#[allow]` to silence a warning introduced by this work.
- The box is capped at 50% CPU/RAM: run every build/test command with `--jobs 2`.
- Money is `rust_decimal::Decimal` only. No `f64` in any cash, fee, or PnL path.
- Records are mode-scoped. **Do not change paper behavior**: the entry-fee booking is live-only; the funding fix lives on the live reconciler.
- Journal text goes through `Memory::append_journal`, which redacts. Do not write journal rows directly.
- Run `cargo fmt` before each commit.

## Review Focus

The five conditions most likely to bite once this ships, most likely first. Each is pinned to a test in the task that owns the code.

1. **Funding booked twice** (funding block *and* the parity check), inflating `booked_total`. Test: `funding_is_booked_and_never_reappears_as_unbooked` (Task 1).
2. **Entry fee booked with the wrong sign** (`+fee` instead of `-fee`), doubling the drift. Test: `an_entry_fee_books_as_a_negative_adjustment` and `a_round_trip_reconciles_both_fees` (Task 2).
3. **Zero entry fee writes an empty adjustment row on every open**, flooding the trade table. Test: `a_zero_entry_fee_books_nothing` (Task 2).
4. **A genuine entry difference hidden** by an over-broad tolerance, so a real book disagreement is never reported. Test: `a_real_entry_difference_is_reported` (Task 3).
5. **The parity residual still fires on funding** because the funding cursor and wallet checkpoint windows misalign. Test: the same Task 1 test asserts no `unbooked_pnl` journal row is produced.

---

## Problem (spec)

Verified in source, not inferred from the log text:

- `LiveReconciler::audit_wallet_parity` (`src/agent/reconciler.rs:612-714`) computes `residual = wallet_delta - booked_delta`, and when `|residual| >= 0.05` it books it as an `adjustment` and journals `unbooked_pnl: wallet moved {wallet_delta} and the book explains {booked_delta}`. Two movements reach it with `booked_delta == 0`:
  1. **Funding** is read (`src/agent/reconciler.rs:359-392`, `/fapi/v1/income?incomeType=FUNDING_FEE`, `src/exchange/binance/executor.rs:914-920`) and journaled/archived, but **not booked** — no `record_adjustment` call.
  2. **Entry commission** is deducted from ledger cash by `Ledger::apply_fill` (`src/ledger.rs:152`) on open, but only `Close | Trim` writes a trade row (`src/agent/execute.rs:759-767`). `record_exit`'s PnL is `cash_after - cash_before` at the exit, so it captures only the exit fee; the entry fee is never in `booked_total`.
- `LiveReconciler::divergence_notes` (`src/agent/reconciler.rs:749-751`) compares `pos.entry != vp.entry` with exact `Decimal` equality. The local weighted-average entry can carry 24+ decimal places while the venue reports 7, so a precision-only difference is logged and the venue book adopted.
- There is a second, uncalled copy of the parity check at `src/agent/loop.rs:626-756`; it is hidden by crate-wide `dead_code` (`src/lib.rs:1-14`) and is never invoked (only `reconciler.rs:409` calls parity).

After this plan: both wallet sources are booked where they happen, the parity check only books genuinely unexplained cash, and the entry comparison ignores sub-tick venue precision.

---

### Task 1: Book funding where it is read

**Files:**
- Modify: `src/agent/reconciler.rs:364-386` (funding `match` arm)
- Test: `src/agent/reconciler.rs` (`#[cfg(test)] mod tests`, currently at line 784)

**Interfaces:**
- Consumes: `Memory::record_adjustment(pnl: Decimal) -> rusqlite::Result<()>` (`src/agent/memory.rs:1529`).
- Produces: no new signature; the funding `Ok(amount)` arm now writes one `adjustment` row before journaling.

- [ ] **Step 1: Write the failing test**

Add to the existing `mod tests` in `src/agent/reconciler.rs` (append; keep the two existing `NoOp` tests). Add the test-module imports shown.

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use crate::exchange::types::{ExchangeError, OrderReq};

    // ... existing noop tests stay ...

    struct StubVenue;

    impl VenueView for StubVenue {
        fn symbol_exists(&self, _symbol: &str) -> bool { true }
        fn min_notional(&self, _symbol: &str) -> Decimal { Decimal::ONE }
        fn bracket_max_leverage(&self, _symbol: &str, _notional: Decimal) -> f64 { 20.0 }
        fn lot_size(&self, _symbol: &str) -> Decimal { Decimal::ONE }
        fn tick_size(&self, _symbol: &str) -> Decimal { Decimal::ONE }
        fn position_qty(&self, _symbol: &str) -> Decimal { Decimal::ZERO }
        fn position_mark(&self, _symbol: &str) -> Decimal { Decimal::ZERO }
        fn position_side(&self, _symbol: &str) -> Option<Side> { None }
    }

    struct ParityExec {
        wallet: StdMutex<Decimal>,
        funding: StdMutex<Decimal>,
    }

    #[async_trait::async_trait]
    impl Executor for ParityExec {
        async fn place(&self, _req: OrderReq) -> Result<Fill, ExchangeError> {
            Err(ExchangeError::Other("no orders in this test".into()))
        }
        fn has_venue(&self) -> bool { true }
        async fn account(&self) -> Result<Option<VenueAccount>, ExchangeError> {
            let wallet = *self.wallet.lock().unwrap();
            Ok(Some(VenueAccount {
                wallet,
                equity: wallet,
                positions: Vec::new(),
                orphan_orders: Vec::new(),
            }))
        }
        async fn funding_since(&self, _since_ms: i64) -> Result<Decimal, ExchangeError> {
            Ok(*self.funding.lock().unwrap())
        }
    }

    fn live_reconciler(memory: Arc<Memory>, exec: Arc<ParityExec>) -> LiveReconciler {
        let exec: Arc<dyn Executor> = exec;
        LiveReconciler::new(ReconcilerContext {
            ledger: Arc::new(RwLock::new(Ledger::default())),
            marks: Arc::new(RwLock::new(HashMap::new())),
            memory,
            exec,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            venue: Arc::new(StubVenue),
            config: Arc::new(ReconcileConfig {
                venue: "mainnet".into(),
                ..ReconcileConfig::default()
            }),
            bus: EventBus::default(),
            archive: None,
        })
    }

    #[tokio::test]
    async fn funding_is_booked_and_never_reappears_as_unbooked() {
        let memory = Arc::new(Memory::in_memory_with_mode("live").unwrap());
        // The funding block only reads when its cursor is positive.
        memory.set_meta("live:funding_since", "1").unwrap();
        let exec = Arc::new(ParityExec {
            wallet: StdMutex::new(Decimal::from(1_000)),
            funding: StdMutex::new(Decimal::ZERO),
        });
        let reconciler = live_reconciler(memory.clone(), exec.clone());

        // Cycle 1: baseline, no funding.
        assert!(reconciler.reconcile().await);
        assert_eq!(memory.booked_total().unwrap(), Decimal::ZERO);

        // Between cycles the venue pays funding and the wallet moves by it.
        let funding = Decimal::new(342, 2); // 3.42
        *exec.wallet.lock().unwrap() = Decimal::from(1_000) + funding;
        *exec.funding.lock().unwrap() = funding;

        assert!(reconciler.reconcile().await);

        assert_eq!(memory.adjustment_total().unwrap(), funding);
        assert_eq!(memory.booked_total().unwrap(), funding);
        assert!(
            memory
                .recent_journal_kinds(&["unbooked_pnl"], 10)
                .unwrap()
                .is_empty(),
            "funding must be booked at the source, not re-reported as unbooked"
        );
        assert_eq!(
            memory.recent_journal_kinds(&["funding"], 10).unwrap().len(),
            1
        );
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --jobs 2 --lib agent::reconciler::tests::funding_is_booked_and_never_reappears_as_unbooked`
Expected: FAIL — `adjustment_total`/`booked_total` are `0`, and one `unbooked_pnl` journal row exists (because funding is not booked).

- [ ] **Step 3: Implement — book the funding**

In `src/agent/reconciler.rs`, inside the `Ok(amount) if !amount.is_zero() =>` arm of the funding `match` (~line 366), add the booking **before** the existing `append_journal` call:

```rust
Ok(amount) if !amount.is_zero() => {
    // Book the funding at the source so `booked_total` moves with the
    // wallet. Otherwise the parity check later in this same cycle
    // re-reports the same money as `unbooked_pnl`.
    if let Err(err) = self.ctx.memory.record_adjustment(amount) {
        tracing::warn!("funding not booked: {err}");
    }
    let _ = self.ctx.memory.append_journal(
        "funding",
        None,
        &format!("funding since last check: {amount} USDT"),
        "",
        None,
    );
    // ... existing archive.append_daily("funding", ...) stays ...
}
```

Do not touch the `Ok(_) => {}` or `Err(err)` arms, and keep the `live:funding_since` write at the end of the block.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --jobs 2 --lib agent::reconciler::tests::funding_is_booked_and_never_reappears_as_unbooked`
Expected: PASS.

- [ ] **Step 5: Run the reconciler module**

Run: `cargo test --jobs 2 --lib agent::reconciler`
Expected: PASS (the two `NoOp` tests plus the new one).

- [ ] **Step 6: Commit**

```bash
cargo fmt
git add src/agent/reconciler.rs
git commit -m "fix(reconcile): book funding before wallet parity"
```

---

### Task 2: Book the live entry commission

**Files:**
- Modify: `src/agent/execute.rs` (add helper at module scope, before `pub(crate) struct ExecEnv` at line 24; wire into the open branch at lines 726-733; add a `#[cfg(test)] mod tests` at the end)
- Test: same file, new test module

**Interfaces:**
- Produces: `pub(crate) fn entry_fee_adjustment(fee: Decimal) -> Option<Decimal>` — `Some(-fee)` for a non-zero fee, `None` for zero.
- Consumes: `Memory::record_adjustment` (already available as `self.memory` in `impl AgentLoop`).

- [ ] **Step 1: Write the failing tests**

Append a test module to `src/agent/execute.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::memory::Memory;

    #[test]
    fn an_entry_fee_books_as_a_negative_adjustment() {
        assert_eq!(
            entry_fee_adjustment(Decimal::new(25, 2)),
            Some(-Decimal::new(25, 2))
        );
    }

    #[test]
    fn a_zero_entry_fee_books_nothing() {
        assert_eq!(entry_fee_adjustment(Decimal::ZERO), None);
    }

    #[test]
    fn a_round_trip_reconciles_both_fees() {
        let memory = Memory::in_memory_with_mode("live").unwrap();
        let entry_fee = Decimal::new(4, 2); // 0.04
        let exit_fee = Decimal::new(4, 2); // 0.04
        let realised = Decimal::from(10);

        // What the open now books.
        if let Some(delta) = entry_fee_adjustment(entry_fee) {
            memory.record_adjustment(delta).unwrap();
        }
        // What the exit already books: realised minus the exit fee.
        memory
            .record_trade("BTCUSDT", "trend", realised - exit_fee, None)
            .unwrap();

        // The wallet moved by realised - entry_fee - exit_fee.
        assert_eq!(
            memory.booked_total().unwrap(),
            realised - entry_fee - exit_fee
        );
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --jobs 2 --lib agent::execute::tests`
Expected: FAIL to compile — `entry_fee_adjustment` is not defined.

- [ ] **Step 3: Implement the helper and wire it in**

Add at module scope in `src/agent/execute.rs` (before `pub(crate) struct ExecEnv<'a>` at line 24):

```rust
/// The wallet adjustment an open must book: the venue takes commission at the
/// fill, and no trade row exists yet, so the fee would otherwise surface later
/// as `unbooked_pnl` against the wallet. Returns `None` for a zero fee.
pub(crate) fn entry_fee_adjustment(fee: Decimal) -> Option<Decimal> {
    (!fee.is_zero()).then(|| -fee)
}
```

Then, in the fill-application block inside `execute_actions`, immediately after the `{ let mut ledger = self.ledger.write().await; ... }` block closes (line 733) and before `let cash_after = ...` (line 734), add:

```rust
// The venue takes the entry commission from the wallet at the fill. An
// open writes no trade row, so book it now; otherwise the next parity
// check reports it as unbooked. Paper has no wallet to reconcile and its
// ledger already carries the fee, so this is live only.
if self.cfg.mode != "paper" && matches!(clamped.action, Action::Open | Action::Add) {
    if let Some(delta) = entry_fee_adjustment(fill.fee) {
        let _ = self.memory.record_adjustment(delta);
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --jobs 2 --lib agent::execute::tests`
Expected: PASS (three tests).

- [ ] **Step 5: Run the wider agent tests for the touched paths**

Run: `cargo test --jobs 2 --lib agent::execute`
Run: `cargo test --jobs 2 --lib agent::reconciler`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt
git add src/agent/execute.rs
git commit -m "fix(exec): book the live entry commission as an adjustment"
```

---

### Task 3: Tolerate the venue's entry-price precision

**Files:**
- Modify: `src/agent/reconciler.rs:749-760` (`divergence_notes` entry/stop/tp comparisons)
- Test: `src/agent/reconciler.rs` (`mod tests`, same module as Task 1)

**Interfaces:**
- Consumes: `rust_decimal::Decimal::round_dp(scale: u32)`.
- Produces: `divergence_notes` keeps its signature; it compares at the venue's reported scale instead of exact equality.

- [ ] **Step 1: Write the failing tests**

Add to the `mod tests` in `src/agent/reconciler.rs`:

```rust
    fn local_pos(entry: &str) -> crate::ledger::Position {
        crate::ledger::Position {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: entry.parse().unwrap(),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        }
    }

    fn venue_pos(entry: &str) -> crate::exchange::types::VenuePosition {
        crate::exchange::types::VenuePosition {
            symbol: "BTCUSDT".into(),
            side: Side::Long,
            qty: Decimal::ONE,
            entry: entry.parse().unwrap(),
            leverage: 1.0,
            stop_px: None,
            take_profit_px: None,
        }
    }

    #[test]
    fn sub_micro_entry_precision_is_not_a_divergence() {
        let local = Ledger {
            cash: Decimal::ZERO,
            margin_used: Decimal::ZERO,
            positions: HashMap::from([(
                "BTCUSDT".to_string(),
                local_pos("64578.095238095238095238095238"),
            )]),
        };
        let account = VenueAccount {
            wallet: Decimal::ZERO,
            equity: Decimal::ZERO,
            positions: vec![venue_pos("64578.0952381")],
            orphan_orders: Vec::new(),
        };
        assert!(divergence_notes(&local, &account).is_empty());
    }

    #[test]
    fn a_real_entry_difference_is_reported() {
        let local = Ledger {
            cash: Decimal::ZERO,
            margin_used: Decimal::ZERO,
            positions: HashMap::from([("BTCUSDT".to_string(), local_pos("100"))]),
        };
        let account = VenueAccount {
            wallet: Decimal::ZERO,
            equity: Decimal::ZERO,
            positions: vec![venue_pos("101")],
            orphan_orders: Vec::new(),
        };
        let notes = divergence_notes(&local, &account);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("entry"));
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --jobs 2 --lib agent::reconciler::tests::sub_micro_entry_precision_is_not_a_divergence`
Expected: FAIL — one `BTCUSDT entry: ...` note is produced.

- [ ] **Step 3: Implement the tolerant comparisons**

In `src/agent/reconciler.rs`, replace the exact equality checks in `divergence_notes` for entry, stop, and take profit with comparisons at the venue's reported scale. Add this helper just above `divergence_notes`:

```rust
/// The venue reports prices at its own scale; the local book carries the
/// weighted average at full `Decimal` precision. A value equal at the venue's
/// scale is the same price, not a divergence.
fn agrees_at_venue_scale(local: Decimal, venue: Decimal) -> bool {
    local.round_dp(venue.scale()) == venue
}
```

Then in `divergence_notes`:

```rust
            if !agrees_at_venue_scale(pos.entry, vp.entry) {
                notes.push(format!("{symbol} entry: local {} vs venue {}", pos.entry, vp.entry));
            }
            if pos.stop_px.zip(vp.stop_px).is_some_and(|(l, v)| !agrees_at_venue_scale(l, v)) {
                notes.push(format!("{symbol} stop: local {:?} vs venue {:?}", pos.stop_px, vp.stop_px));
            }
            if pos
                .take_profit_px
                .zip(vp.take_profit_px)
                .is_some_and(|(l, v)| !agrees_at_venue_scale(l, v))
            {
                notes.push(format!(
                    "{symbol} tp: local {:?} vs venue {:?}",
                    pos.take_profit_px, vp.take_profit_px
                ));
            }
```

Leave the `qty` comparison exact: quantity is not a price and must match to the base unit.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --jobs 2 --lib agent::reconciler::tests`
Expected: PASS — the precision test is silent, the `100` vs `101` test reports exactly one `entry` note.

- [ ] **Step 5: Commit**

```bash
cargo fmt
git add src/agent/reconciler.rs
git commit -m "fix(reconcile): compare entry and protection at venue precision"
```

---

### Task 4: Remove the dead duplicate parity check

**Files:**
- Modify: `src/agent/loop.rs:626-756` (delete `fn audit_wallet_parity`)
- Modify: `src/agent/loop.rs:19` (drop the now-unused `WalletCheckpoint` import)

**Interfaces:** none; the function is never called.

- [ ] **Step 1: Delete the method and its now-unused import**

Delete the whole method including its doc comment, from the `/// Reconcile the venue's wallet with the booked trade table.` comment through the method's closing brace (`src/agent/loop.rs:626-756`). It is never invoked; the live path is `LiveReconciler::audit_wallet_parity` (`src/agent/reconciler.rs:612`).

Change line 19 from:

```rust
use crate::agent::memory::{Memory, PlaybookReview, WalletCheckpoint};
```

to:

```rust
use crate::agent::memory::{Memory, PlaybookReview};
```

- [ ] **Step 2: Verify the crate still builds cleanly**

Run: `cargo build --jobs 2`
Expected: SUCCESS with no new `unused import` or `unused variable` warnings.

- [ ] **Step 3: Run the loop tests**

Run: `cargo test --jobs 2 --lib agent::loop`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
cargo fmt
git add src/agent/loop.rs
git commit -m "chore(agent): drop the dead wallet parity copy in loop"
```

---

### Task 5: Whole-suite verification

**Files:** none.

- [ ] **Step 1: Run the full library test suite**

Run: `cargo test --jobs 2 --lib`
Expected: PASS.

- [ ] **Step 2: Run clippy at the project's lint level**

Run: `cargo clippy --jobs 2 --all-targets`
Expected: no new warnings from the four touched files.

- [ ] **Step 3: Commit (only if Step 1 or 2 required a fix)**

If a fix was needed:

```bash
cargo fmt
git add -A
git commit -m "test: cover wallet parity accounting fixes"
```

---

## Follow-ups (not in this plan)

Discovered while writing this plan; each is a real but separate gap. Open one issue per item rather than widening this change.

- `AgentLoop::flatten_all` (`src/agent/loop.rs:787-806`) applies the fill and journals `flatten` but never calls `record_exit`/`record_trade`, so an owner flatten can still surface as `unbooked_pnl`. Fix by booking `cash_after - cash_before` as an `origin = "owner"` exit or an adjustment.
- `execution_engine::LiveExecutionEngine` (`src/agent/execution_engine.rs:180`) is never instantiated; the live runtime uses `execute.rs`. If it is wired later, it must reuse `entry_fee_adjustment` in its `Action::Open | Action::Add` branch (`src/agent/execution_engine.rs:513-515`).
- `parse_funding_income` (`src/exchange/binance/parse.rs:522-535`) includes rows whose `incomeType` is missing (`is_some_and` returns false). The `/fapi/v1/income` query already filters to `FUNDING_FEE`, so this is low risk; skip rows with no `incomeType` to be strict.
