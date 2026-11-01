# Queen Measurement and Evolution Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the Queen's record score the decision she actually made, make the playbook cadence mean what it documents, and stop the evolution window from being discarded or lost.

**Architecture:** Five small, independent changes at existing seams. Attribution moves from the close intent to the open thesis. `cadence_due` gains the period it documents. `ShadowWindow` round-trips through the `meta` table and stops advancing on flat cycles. Engine-generated holds bypass `decisions`. `bump_tool` counts data returned, not call success. No new modules, no new config keys, no strategy changes.

**Tech Stack:** Rust 2024, `rusqlite` (SQLite + WAL), `rust_decimal`, `serde_json`, `tokio`, `async-trait`; tests via `cargo test`, lints via `cargo clippy --all-targets -- -D warnings`.

**Spec:** `docs/ANALYSIS-2026-11-01.md`

## Global Constraints

- Edition 2024, `rust-version = "1.85"`; `unsafe_code = "warn"`, clippy `all` and `pedantic` warn (see `Cargo.toml`).
- Every change keeps the Queen's model-facing behaviour identical unless the spec says otherwise. D1–D5 are measurement fixes, not strategy changes.
- Do not change: the system prompt, the two-channel rule, `sizing.rs` thresholds, the guard, the venue adapter, the dashboard, or any `AGENT_*` default.
- Money is `rust_decimal::Decimal`; never introduce `f64` for a price, size or PnL. Confidence and Brier stay `f64`.
- Engine-generated strings used in comparisons live in one place (`src/agent/brain.rs` constants), never duplicated as literals.
- **Commit policy:** `AGENTS.md` forbids commits unless the operator asked. Run a task's commit step only when the operator approved commits for this run; otherwise leave the change uncommitted and report it.
- No reviewer subagent is permitted (`AGENTS.md`). Review inline.

## Review Focus

- A trim that leaves a position: it must contribute PnL to attribution at the **entry** edge, and must not create a calibration sample.
- A close with no open thesis: PnL must still be recorded under the exit's declared class, with no calibration sample — not a crash and not a zero-confidence sample.
- A restart mid-window: the same version, body and decision count must come back, and a flat cycle must not advance the count.
- A model-authored rationale that begins with the engine's transport prefix: only engine-built strings are classified as engine holds; the model's own hold stays a decision.
- A tool that errors, one that returns `{"items":[]}`, and one that returns real rows: the first two are misses, the third is a hit, and the model sees exactly the same output in all three cases.

---

### Task 1: Score exits against the entry thesis

**Files:**
- Modify: `src/agent/memory.rs:339-347` (add `open_thesis_by_coin`; leave `thesis_by_coin` as the any-row lookup)
- Modify: `src/agent/loop.rs:646` (guard) and `:1309-1382` (close/trim attribution + calibration)
- Test: `src/agent/loop.rs` (`#[cfg(test)] mod tests`, line ~2529)
- Test: `tests/memory.rs`

**Interfaces:**
- Consumes: `Memory::thesis_by_coin(&self, coin: &str) -> rusqlite::Result<Option<Thesis>>` (unchanged), `Thesis { edge_class: String, confidence: f64, closed: bool, .. }` (`src/agent/memory.rs:26`).
- Produces: `Memory::open_thesis_by_coin(&self, coin: &str) -> rusqlite::Result<Option<Thesis>>` — the same row filtered to `closed = 0`, for scoring exits; `fn exit_score(thesis: Option<&Thesis>, exit: &QueenIntent) -> (EdgeClass, Option<f64>)` — private to `loop.rs`. `EdgeClass::parse(&str) -> Option<EdgeClass>` already exists (`types.rs:37`).

- [ ] **Step 1: Write the failing unit tests for `exit_score`**

Add to the `mod tests` in `src/agent/loop.rs` (it already imports `super::*` and `EdgeClass`):

```rust
fn thesis_with(edge: &str, confidence: f64) -> Thesis {
    Thesis {
        id: 1,
        coin: "ATOMUSDT".into(),
        side: "long".into(),
        thesis: "t".into(),
        invalidation: "i".into(),
        edge_class: edge.into(),
        created: 0,
        closed: false,
        confidence,
    }
}

fn exit_intent(edge: EdgeClass, confidence: f64) -> QueenIntent {
    QueenIntent {
        action: Action::Close,
        coin: Some("ATOMUSDT".into()),
        side: None,
        size_usd: None,
        leverage: None,
        stop_px: None,
        take_profit_px: None,
        edge_class: edge,
        thesis: String::new(),
        invalidation: String::new(),
        confidence,
        evidence: Vec::new(),
    }
}

#[test]
fn exit_score_prefers_the_entry_thesis() {
    let thesis = thesis_with("funding", 0.7);
    let (edge, said) = exit_score(Some(&thesis), &exit_intent(EdgeClass::MeanReversion, 0.9));
    assert_eq!(edge, EdgeClass::Funding, "the position was opened on funding");
    assert_eq!(said, Some(0.7), "the entry confidence is the one to score");
}

#[test]
fn exit_score_has_no_calibration_sample_without_a_thesis() {
    let (edge, said) = exit_score(None, &exit_intent(EdgeClass::MeanReversion, 0.9));
    assert_eq!(edge, EdgeClass::MeanReversion, "no thesis: keep the only label");
    assert_eq!(said, None, "no stated confidence, so no calibration fiction");
}
```

- [ ] **Step 2: Write the failing memory test**

Add to `tests/memory.rs`:

```rust
#[test]
fn the_open_thesis_lookup_ignores_a_closed_row() {
    let m = mem();
    m.upsert_thesis(&Thesis {
        id: 0,
        coin: "ATOMUSDT".into(),
        side: "long".into(),
        thesis: "t".into(),
        invalidation: "i".into(),
        edge_class: "funding".into(),
        created: 0,
        closed: false,
        confidence: 0.6,
    })
    .expect("upsert");
    assert!(m.open_thesis_by_coin("ATOMUSDT").unwrap().is_some());

    m.close_thesis("ATOMUSDT").unwrap();
    assert!(
        m.open_thesis_by_coin("ATOMUSDT").unwrap().is_none(),
        "a closed thesis must not score a new exit"
    );
    assert!(
        m.thesis_by_coin("ATOMUSDT").unwrap().is_some(),
        "the row still exists for diagnostics"
    );
}
```

- [ ] **Step 3: Run both to verify they fail**

Run: `cargo test --lib exit_score`
Expected: FAIL — `cannot find function exit_score in this scope`.

Run: `cargo test --test memory the_open_thesis_lookup_ignores_a_closed_row`
Expected: FAIL — `no method named open_thesis_by_coin`.

- [ ] **Step 4: Add `open_thesis_by_coin` to `Memory`**

In `src/agent/memory.rs`, directly after `thesis_by_coin`, add:

```rust
    /// The thesis that still governs a position. A closed row is history and
    /// must not label or score the next exit on this coin.
    pub fn open_thesis_by_coin(&self, coin: &str) -> rusqlite::Result<Option<Thesis>> {
        let conn = self.guard();
        let mut stmt = conn.prepare(
            "SELECT id, coin, side, thesis, invalidation, edge_class, created, closed, confidence
             FROM queen_thesis WHERE coin = ?1 AND closed = 0
             ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![coin], row_to_thesis)?;
        rows.next().transpose()
    }
```

- [ ] **Step 5: Implement `exit_score` in `src/agent/loop.rs`**

Add near `decision_specs` (outside the impl, before `#[cfg(test)] mod tests`), and add `EdgeClass` to the `crate::agent::types` import at the top of the file:

```rust
/// The edge and confidence a position is scored against when it is reduced or
/// closed. The thesis recorded at entry is the only honest label: the exit
/// action's `edge_class` is a re-declaration by the same model, and the entry
/// confidence is the number the open actually claimed.
fn exit_score(thesis: Option<&Thesis>, exit: &QueenIntent) -> (EdgeClass, Option<f64>) {
    match thesis {
        Some(thesis) => {
            let edge = EdgeClass::parse(&thesis.edge_class).unwrap_or(EdgeClass::Other);
            let stated = (thesis.confidence > 0.0).then_some(thesis.confidence);
            (edge, stated)
        }
        None => (exit.edge_class, None),
    }
}
```

- [ ] **Step 6: Apply it in the close/trim block**

In the guard fill path at `src/agent/loop.rs:646`, change `thesis_by_coin(&fill.symbol)` to `open_thesis_by_coin(&fill.symbol)` — a guard exit scores the open thesis, never a closed one.

Then replace `src/agent/loop.rs:1309-1382` with the block below. The ordering is the change: `fully_closed` is computed before calibration, the thesis is read once (before `close_thesis`), and a trim never scores a sample.

```rust
                                if matches!(clamped.action, Action::Close | Action::Trim)
                                    && applied.is_ok()
                                {
                                    let thesis = clamped
                                        .coin
                                        .as_deref()
                                        .and_then(|coin| {
                                            self.memory.open_thesis_by_coin(coin).ok().flatten()
                                        });
                                    let (edge, stated) = exit_score(thesis.as_ref(), &clamped);
                                    let pnl = cash_after - cash_before;
                                    // A trim that leaves a position is a partial exit: its
                                    // PnL belongs in edge attribution but must not advance the
                                    // evolution cadence or score the same entry twice. A close
                                    // always ends the thesis, even if the venue left dust behind.
                                    let remaining_qty = {
                                        let ledger = self.ledger.read().await;
                                        clamped
                                            .coin
                                            .as_deref()
                                            .and_then(|coin| ledger.positions.get(coin))
                                            .map_or(Decimal::ZERO, |pos| pos.qty.abs())
                                    };
                                    let fully_closed =
                                        clamped.action == Action::Close || remaining_qty.is_zero();
                                    if fully_closed {
                                        if let Some(confidence) = stated {
                                            let realised = if pnl > Decimal::ZERO { 1.0 } else { 0.0 };
                                            let brier = metrics::brier(confidence, &[realised]);
                                            let _ = self.memory.append_calibration(
                                                confidence,
                                                realised,
                                                brier,
                                            );
                                            if let Some(archive) = &self.archive {
                                                archive.append_daily(
                                                    "calibration",
                                                    &serde_json::json!({
                                                        "ts": chrono::Utc::now().to_rfc3339(),
                                                        "said": confidence,
                                                        "realised": realised,
                                                        "brier": brier,
                                                        "pnl": pnl.to_string(),
                                                    }),
                                                );
                                            }
                                        }
                                    }
                                    if let Some(coin) = clamped.coin.as_deref() {
                                        if fully_closed {
                                            let _ = self.memory.record_trade(
                                                coin,
                                                edge.as_str(),
                                                pnl,
                                            );
                                        } else {
                                            let _ = self.memory.record_partial_trade(
                                                coin,
                                                edge.as_str(),
                                                pnl,
                                            );
                                        }
                                    }
                                    if fully_closed {
                                        if let Some(coin) = clamped.coin.as_deref() {
                                            if let Some(archive) = &self.archive {
                                                archive.append_daily(
                                                    "theses",
                                                    &serde_json::json!({
                                                        "event": "close",
                                                        "coin": coin,
                                                        "thesis": thesis.as_ref().map(|t| t.thesis.clone()),
                                                        "invalidation": thesis.as_ref().map(|t| t.invalidation.clone()),
                                                        "edge_class": edge.as_str(),
                                                    }),
                                                );
                                            }
                                            let _ = self.memory.close_thesis(coin);
                                        }
                                    }
                                }
```

- [ ] **Step 7: Run the targeted tests**

Run: `cargo test --lib exit_score`
Expected: PASS (2 tests).

Run: `cargo test --test memory the_open_thesis_lookup_ignores_a_closed_row`
Expected: PASS.

- [ ] **Step 8: Run the full suite and lints**

Run: `cargo test`
Expected: all pass, with one intended fixture change. `tests/loop.rs::a_trim_records_partial_pnl_and_keeps_the_thesis` currently asserts `calibration_summary().0 == 1` under the message "a trim's stated confidence is scored". Under D1 a trim does **not** score a sample; change that assertion to `0` and its message to "a partial exit does not score the entry twice", leaving the PnL and edge-class assertions intact. No other test asserts a close-path sample.

Run: `cargo clippy --all-targets -- -D warnings`
Expected: clean.

- [ ] **Step 9: Commit (only with operator approval)**

```bash
git add src/agent/loop.rs src/agent/memory.rs tests/memory.rs
git commit -m "fix(attribution): score exits against the entry thesis"
```

---

### Task 2: One evolution cadence

**Files:**
- Modify: `src/agent/evolution.rs:180-192` (`cadence_due`)
- Modify: `src/agent/loop.rs:132` and `:218` (a notification counter)
- Modify: `src/agent/loop.rs:1517-1534` (dashboard "due" gate)
- Test: `tests/evolution.rs`

**Interfaces:**
- Produces: `pub fn cadence_due(closed: u64, every: usize, min_closed: u64) -> bool` — true at `closed == min_closed`, then at `min_closed + k * every`; with `min_closed == 0`, at every multiple of `every`. Also `QueenLoop::last_due_notified: AtomicU64`, which throttles the dashboard notification only.
- Consumes: `pub fn evolution_due(closed: u64, brier: f64, every: usize, min_closed: u64, threshold: f64, samples: i64, min_samples: i64) -> bool` (`evolution.rs:206`), unchanged.

- [ ] **Step 1: Write the failing cadence test**

Add to `tests/evolution.rs`:

```rust
#[test]
fn cadence_opens_at_the_minimum_then_every_period() {
    use autobees::agent::evolution::cadence_due;
    assert!(cadence_due(5, 50, 5), "the path opens at the minimum");
    assert!(!cadence_due(8, 50, 5), "eight trades is not a cadence");
    assert!(!cadence_due(54, 50, 5));
    assert!(cadence_due(55, 50, 5), "then once every 50 trades after it");
    assert!(cadence_due(105, 50, 5));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --test evolution cadence_opens_at_the_minimum_then_every_period`
Expected: FAIL at `assert!(!cadence_due(8, 50, 5))` — the current function returns true for every count past the minimum.

- [ ] **Step 3: Implement the cadence**

Replace `cadence_due` in `src/agent/evolution.rs` with:

```rust
pub fn cadence_due(closed: u64, every: usize, min_closed: u64) -> bool {
    if closed == 0 {
        return false;
    }
    if min_closed == 0 {
        return every > 0 && closed % u64::try_from(every).unwrap_or(u64::MAX) == 0;
    }
    if closed < min_closed {
        return false;
    }
    if closed == min_closed {
        return true;
    }
    let every = u64::try_from(every).unwrap_or(u64::MAX);
    every > 0 && (closed - min_closed) % every == 0
}
```

Keep the existing doc comment above it and correct the first line to say: "Process review becomes due at the minimum, then once every `every` closed trades after it."

- [ ] **Step 4: Make the dashboard gate use the same rule, without touching `last_evolved`**

The gate is a notification, not the proposal path: storing into `last_evolved` there would suppress a real proposal later at the same trade count. Add a field to `QueenLoop` beside `last_evolved` (`src/agent/loop.rs:132`):

```rust
    /// The closed-trade count whose "playbook due" event was already published.
    /// Notification only: it never gates a proposal.
    pub last_due_notified: AtomicU64,
```

Initialize it in `new()` beside `last_evolved: AtomicU64::new(last_evolved),`:

```rust
            last_due_notified: AtomicU64::new(0),
```

Then replace the condition at `src/agent/loop.rs:1517-1534` with one call and the notification counter (the existing `self.last_evolved.store(...)` inside the block changes to the new counter):

```rust
            if evolution::evolution_due(
                closed,
                brier,
                self.cfg.evolve_trades,
                self.cfg.evolve_min_trades,
                self.cfg.supersede_brier,
                samples,
                self.cfg.supersede_min_samples,
            ) && self.last_due_notified.load(Ordering::Relaxed) != closed
            {
                self.last_due_notified.store(closed, Ordering::Relaxed);
```

- [ ] **Step 5: Run the cadence tests**

Run: `cargo test --test evolution cadence`
Expected: PASS — the new test plus `cadence_fires_every_n_closed_trades`, `cadence_opens_once_the_minimum_is_met`, `evolution_opens_on_cadence_even_when_calibrated`, `evolution_opens_on_degradation_before_the_cadence_minimum`, `evolution_stays_shut_when_neither_trigger_fires`.

- [ ] **Step 6: Run the full suite and lints, then commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: clean.

```bash
git add src/agent/evolution.rs src/agent/loop.rs tests/evolution.rs
git commit -m "fix(evolution): make the proposal cadence match its period"
```

---

### Task 3: A shadow window that survives a restart and ignores flat cycles

**Files:**
- Modify: `src/agent/evolution.rs:220` (derive) and `:252` (no logic change — confirm `is_full`)
- Modify: `src/agent/memory.rs` (add `save_shadow` / `load_shadow` beside `set_meta`/`meta`, ~line 165)
- Modify: `src/agent/loop.rs:223` (boot) and `:1626-1697` (`maybe_evolve`)
- Test: `tests/memory.rs`, `tests/loop.rs`

**Interfaces:**
- Produces: `Memory::save_shadow(&self, window: Option<&ShadowWindow>) -> rusqlite::Result<()>` and `Memory::load_shadow(&self) -> Option<ShadowWindow>`; `ShadowWindow: Serialize + Deserialize`.
- Consumes: `ShadowWindow { version, body, max, decisions, live, live_marks, cand, cand_marks, fee_bps }` (`evolution.rs:221-234`); `meta` key `evolution:shadow`.

- [ ] **Step 1: Write the failing round-trip test**

Add to `tests/memory.rs` (imports: `std::collections::HashMap`, `autobees::agent::types::QueenDecision`):

```rust
#[test]
fn shadow_window_survives_a_round_trip() {
    use autobees::agent::evolution::ShadowWindow;

    let m = mem();
    let mut window = ShadowWindow::new(2, "candidate body", 25);
    window.record(
        &QueenDecision::hold("live"),
        &QueenDecision::hold("cand"),
        &HashMap::new(),
    );
    m.save_shadow(Some(&window)).expect("save");

    let back = m.load_shadow().expect("a window comes back");
    assert_eq!(back.version, 2);
    assert_eq!(back.body, "candidate body");
    assert_eq!(back.decisions, 1);
    assert_eq!(back.max, 25);

    m.save_shadow(None).expect("clear");
    assert!(m.load_shadow().is_none(), "a cleared window stays cleared");
}
```

- [ ] **Step 2: Write the failing flat-cycle test**

Add to `tests/loop.rs` (it already has `EvolvingMaker`, `build`, `NoopExec`, `StubVenue`):

```rust
/// A window is an A/B of decisions either book acted on. Two identical holds
/// carry no divergence, and 25 of them would fill the window without a single
/// comparison.
#[tokio::test]
async fn a_flat_cycle_does_not_advance_the_shadow() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    for _ in 0..10 {
        memory
            .record_trade("BTCUSDT", "trend", Decimal::from(1))
            .unwrap();
    }
    let proposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let queen = build(
        memory.clone(),
        Box::new(EvolvingMaker {
            cand: Mutex::new(VecDeque::from([QueenDecision::hold("cand")])),
            proposals: proposals.clone(),
        }),
        Arc::new(NoopExec),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert_eq!(
        proposals.load(Ordering::Relaxed),
        1,
        "ten closed trades open the cadence"
    );
    let window = queen.shadow.lock().await;
    let window = window.as_ref().expect("the cadence opened a window");
    assert_eq!(window.decisions, 0, "a hold must not advance the window");
}
```

- [ ] **Step 3: Run both to verify they fail**

Run: `cargo test --test memory shadow_window_survives_a_round_trip`
Expected: FAIL — `no method named save_shadow`.

Run: `cargo test --test loop a_flat_cycle_does_not_advance_the_shadow`
Expected: FAIL — `decisions` is 1 (the hold was recorded), and `decide_under` panics on the empty candidate queue.

- [ ] **Step 4: Make the window serializable**

In `src/agent/evolution.rs`, add `use serde::{Deserialize, Serialize};` and change the derive at line 220:

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShadowWindow {
```

- [ ] **Step 5: Add persistence to `Memory`**

In `src/agent/memory.rs`, after `meta`:

```rust
    pub fn save_shadow(
        &self,
        window: Option<&crate::agent::evolution::ShadowWindow>,
    ) -> rusqlite::Result<()> {
        let conn = self.guard();
        match window {
            Some(window) => {
                let body = serde_json::to_string(window).unwrap_or_else(|_| "null".into());
                conn.execute(
                    "INSERT INTO meta (key, value) VALUES ('evolution:shadow', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![body],
                )?;
            }
            None => {
                conn.execute("DELETE FROM meta WHERE key = 'evolution:shadow'", [])?;
            }
        }
        Ok(())
    }

    pub fn load_shadow(&self) -> Option<crate::agent::evolution::ShadowWindow> {
        let raw = self.meta("evolution:shadow").ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }
```

- [ ] **Step 6: Load at boot**

In `src/agent/loop.rs::new`, beside `let last_evolved = ...`:

```rust
        let shadow = memory.load_shadow();
```

and change the field initializer at line 223 to:

```rust
            shadow: tokio::sync::Mutex::new(shadow),
```

- [ ] **Step 7: Skip flat cycles and persist every transition**

In `maybe_evolve`, three edits:

1. Replace the window construction at `1644-1647` with:

```rust
            let window = evolution::ShadowWindow::new(version, body, self.cfg.shadow_trades)
                .with_fee_bps(self.cfg.sim_fee_bps);
            let _ = self.memory.save_shadow(Some(&window));
            *self.shadow.lock().await = Some(window);
```

2. In `evolution.rs`, make `record` count only actionable cycles (either book proposed an action): wrap `self.decisions += 1;` in `if !live.actions.is_empty() || !cand.actions.is_empty() { ... }`. A flat cycle still runs the candidate turn — a looser candidate trading where the live book does not must stay visible — but it does not advance the window.

3. After `window.record(live, &candidate, marks);` add `let _ = self.memory.save_shadow(Some(&*window));`; and after `*guard = None; drop(guard);` add:

```rust
        let _ = self.memory.save_shadow(None);
```

- [ ] **Step 8: Run the targeted tests**

Run: `cargo test --test memory shadow_window_survives_a_round_trip`
Expected: PASS.

Run: `cargo test --test loop a_flat_cycle_does_not_advance_the_shadow`
Expected: PASS.

Run: `cargo test --test evolution shadow_window_is_full_and_evaluates`
Expected: PASS.

- [ ] **Step 9: Run the full suite and lints, then commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: clean.

```bash
git add src/agent/evolution.rs src/agent/memory.rs src/agent/loop.rs tests/memory.rs tests/loop.rs
git commit -m "fix(evolution): persist the shadow window and ignore flat cycles"
```

---

### Task 4: Engine holds are not decisions

**Files:**
- Modify: `src/agent/brain.rs:367,449` (constants) and its use sites
- Modify: `src/agent/runtime.rs:136` (the third daily-cap site)
- Modify: `src/agent/loop.rs` (classifier + early return after the decision turn, ~line 899)
- Test: `src/agent/loop.rs` (`mod tests`), `tests/loop.rs`

**Interfaces:**
- Produces: `pub const TRANSPORT_PREFIX: &str = "transport failure:";` and `pub const DAILY_CAP_HOLD: &str = "daily cap";` in `crate::agent::brain`; `fn engine_hold(decision: &QueenDecision) -> Option<&'static str>` private to `loop.rs`.
- Consumes: `Memory::append_journal(kind, coin, text, tags, decision_id)`, `Memory::decision_rows() -> rusqlite::Result<Vec<(i64, String, String)>>`.

- [ ] **Step 1: Write the failing unit tests**

Add to `mod tests` in `src/agent/loop.rs`:

```rust
#[test]
fn engine_holds_are_classified_by_their_own_strings() {
    let transport = QueenDecision::hold(format!(
        "{} request timeout after 45000ms",
        crate::agent::brain::TRANSPORT_PREFIX
    ));
    assert_eq!(engine_hold(&transport), Some("transport"));

    let budget = QueenDecision::hold(crate::agent::brain::DAILY_CAP_HOLD);
    assert_eq!(engine_hold(&budget), Some("budget"));

    assert_eq!(engine_hold(&QueenDecision::hold("no edge")), None);
}
```

- [ ] **Step 2: Write the failing loop test**

Add to `tests/loop.rs`, next to `hold_journalled`:

```rust
/// A cycle in which no model answered is not a model turn. It must wake the
/// board and leave the decision record alone.
#[tokio::test]
async fn a_transport_failure_is_not_a_decision() {
    let memory = Arc::new(Memory::in_memory().unwrap());
    let queen = build(
        memory.clone(),
        Box::new(FakeMaker(QueenDecision::hold(format!(
            "{} timed out",
            autobees::agent::brain::TRANSPORT_PREFIX
        )))),
        Arc::new(NoopExec),
        true,
    );

    queen.cycle(&StubVenue, Decimal::from(1_000)).await;

    assert!(
        memory.decision_rows().unwrap().is_empty(),
        "no model turn, no decision row"
    );
    let log = memory.recent_journal(10, None).unwrap();
    assert!(log.iter().any(|e| e.kind == "hold" && e.text.contains("timed out")));
}
```

- [ ] **Step 3: Run both to verify they fail**

Run: `cargo test --lib engine_holds_are_classified`
Expected: FAIL — `cannot find function engine_hold` / `TRANSPORT_PREFIX`.

Run: `cargo test --test loop a_transport_failure_is_not_a_decision`
Expected: FAIL — `decision_rows` contains one row.

- [ ] **Step 4: Name the engine strings once**

In `src/agent/brain.rs`, above `ChatToolBrain`:

```rust
/// The prefix every transport failure carries. The loop classifies a hold as
/// an engine hold by this string, so it is defined once.
pub const TRANSPORT_PREFIX: &str = "transport failure:";
/// The hold returned when the daily spend cap refuses the turn.
pub const DAILY_CAP_HOLD: &str = "daily cap";
```

Replace both `QueenDecision::hold(format!("transport failure: {err}"))` call sites with `QueenDecision::hold(format!("{TRANSPORT_PREFIX} {err}"))`, and every `QueenDecision::hold("daily cap")` — two in `brain.rs`, one in `runtime.rs:136` — with `QueenDecision::hold(crate::agent::brain::DAILY_CAP_HOLD)`.

- [ ] **Step 5: Add the classifier in `src/agent/loop.rs`**

Place next to `exit_score`:

```rust
/// A hold the engine produced, not the model. It is journaled and published,
/// but `decisions` holds model turns only.
fn engine_hold(decision: &QueenDecision) -> Option<&'static str> {
    let rationale = decision.rationale.as_str();
    if rationale.starts_with(crate::agent::brain::TRANSPORT_PREFIX) {
        Some("transport")
    } else if rationale == crate::agent::brain::DAILY_CAP_HOLD {
        Some("budget")
    } else {
        None
    }
}
```

- [ ] **Step 6: Return before recording**

In `cycle_with`, immediately after the decision block closes (`let mut decision = { ... };`, around line 898) and before the post-decision sensing comment, insert:

```rust
        if engine_hold(&decision).is_some() {
            let _ = self.memory.append_journal(
                "hold",
                None,
                &decision.rationale,
                "engine",
                None,
            );
            self.bus.publish(
                "thought",
                serde_json::json!({ "rationale": decision.rationale }),
            );
            self.refresh_snapshot().await;
            self.snapshot.write().await.last_thought = Some(decision.rationale.clone());
            self.archive_equity().await;
            self.archive_metrics().await;
            return decision;
        }
```

- [ ] **Step 7: Run the targeted tests**

Run: `cargo test --lib engine_holds_are_classified`
Expected: PASS.

Run: `cargo test --test loop a_transport_failure_is_not_a_decision`
Expected: PASS.

- [ ] **Step 8: Run the full suite and lints, then commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: clean. Any test that asserted a `decisions` row for a transport hold must now assert a journal entry instead.

```bash
git add src/agent/brain.rs src/agent/runtime.rs src/agent/loop.rs tests/loop.rs
git commit -m "fix(journal): keep engine holds out of the decision record"
```

---

### Task 5: Usefulness means data came back

**Files:**
- Modify: `src/agent/tools.rs:322-323` (`call`)
- Modify: `src/agent/tools.rs` (add `returned_data` near `ToolOutput`)
- Test: `tests/tools.rs`

**Interfaces:**
- Produces: `pub fn returned_data(out: &ToolOutput) -> bool`.
- Consumes: `pub struct ToolOutput(pub serde_json::Value)` (`tools.rs:267`), `Memory::bump_tool(&self, tool: &str, hit: bool)` (`memory.rs:565`).

- [ ] **Step 1: Write the failing test**

Add to `tests/tools.rs`:

```rust
#[test]
fn usefulness_means_data_not_success() {
    use autobees::agent::tools::{ToolOutput, returned_data};
    use serde_json::json;

    assert!(
        !returned_data(&ToolOutput(json!({"items": [], "note": "no news provider"}))),
        "an empty feed is a miss even when the call succeeded"
    );
    assert!(!returned_data(&ToolOutput(json!([]))));
    assert!(!returned_data(&ToolOutput(json!(null))));
    assert!(!returned_data(&ToolOutput(json!(""))));

    assert!(returned_data(&ToolOutput(json!({"items": [{"title": "x"}]}))));
    assert!(returned_data(&ToolOutput(json!({"symbol": "BTCUSDT", "rsi": 55.0}))));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --test tools usefulness_means_data_not_success`
Expected: FAIL — `returned_data` is not exported.

- [ ] **Step 3: Implement `returned_data`**

In `src/agent/tools.rs`, after `pub struct ToolOutput(pub Value);`:

```rust
/// Whether a successful call actually carried data. `Ok` only says the tool
/// did not fail: an empty feed, an empty array and a blank string are misses.
/// A tool that reports its rows under `items` is as useful as that array.
pub fn returned_data(out: &ToolOutput) -> bool {
    fn blank(value: &Value) -> bool {
        match value {
            Value::Null => true,
            Value::Array(items) => items.is_empty(),
            Value::Object(map) => map.is_empty(),
            Value::String(text) => text.trim().is_empty(),
            _ => false,
        }
    }

    match &out.0 {
        Value::Object(map) => match map.get("items") {
            Some(Value::Array(items)) => !items.is_empty(),
            _ => !blank(&out.0),
        },
        other => !blank(other),
    }
}
```

- [ ] **Step 4: Count data, not success**

In `call`, replace:

```rust
    let _ = ctx.memory.bump_tool(name.as_str(), result.is_ok());
```

with:

```rust
    let useful = matches!(&result, Ok(out) if returned_data(out));
    let _ = ctx.memory.bump_tool(name.as_str(), useful);
```

- [ ] **Step 5: Run the targeted test**

Run: `cargo test --test tools usefulness_means_data_not_success`
Expected: PASS.

- [ ] **Step 6: Run the full suite and lints, then commit**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: clean.

```bash
git add src/agent/tools.rs tests/tools.rs
git commit -m "fix(tools): count returned data as usefulness"
```

---

## Self-Review

**Spec coverage:** D1 → Task 1. D2 → Task 2. D3 → Task 3. D4 → Task 4. D5 → Task 5. Out-of-scope items are untouched by every task. Acceptance items 1–5 map to tasks 1, 2, 3, 4, 5; item 6 is each task's final check.

**Type consistency:** `exit_score` returns `(EdgeClass, Option<f64>)` and both call sites use `edge.as_str()` and `confidence`. `save_shadow(Option<&ShadowWindow>)` / `load_shadow() -> Option<ShadowWindow>` are called with `Some(&window)`, `Some(&*window)` and `None`, all coercible to the declared type. `engine_hold` returns `Option<&'static str>` and the early return ignores the value (the journal text is the rationale); this is deliberate — the tag is `"engine"`, not the class. `returned_data(&ToolOutput)` is called with `out` from `Ok(out)`.

**Review Focus:** each row has a test in its owning task — trim/close in Task 1 Step 1 (`exit_score` + the block's `fully_closed` gate), no-thesis close in Task 1 Step 1, restart in Task 3 Steps 1–2, model-authored prefix in Task 4 Step 1 (`engine_hold(&hold("no edge")) == None`), tool empty-vs-error in Task 5 Step 1.
