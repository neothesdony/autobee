# Wire the Unwired Features — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close every "coded but not wired" gap found in the 2026-10-19 audit — thesis persistence, a real playbook evolution loop (propose → forward A/B shadow → promote → activate), persistent closed-trade accounting, worker record plumbing, and removal of dead code.

**Architecture:** Two independent phases. Phase A (Tasks 1–5) fixes data correctness and deletes dead code — each lands on its own with no dependency on evolution. Phase B (Tasks 6–8) adds the evolution engine: on cadence the Queen proposes a candidate playbook; the loop runs a forward A/B shadow window (`decide_under` runs the candidate in parallel on paper); `shadow_run` + a new `build_promo_metrics` compare PnL/drawdown; `promote` (already tested) decides; promotion activates the version and archives it.

**Tech Stack:** Rust (edition 2024, rust-version 1.85), tokio, rusqlite (SQLite), serde_json, rust_decimal. Tests are integration tests in `tests/` plus unit tests in `src/**/*.rs` `#[cfg(test)]`.

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` (§2.1 thesis, §8.8 evolution/shadow/promote, §9 readiness, §4 memory retrieval). The audit that scoped these tasks is the prior conversation (findings A–E in the 2026-10-19 "analyze all code" answer).

## Global Constraints

- rust-version 1.85; no APIs newer than that (do not use `AtomicU64::try_update`, use `fetch_update` under `#[allow(deprecated)]` or a CAS loop).
- `cargo clippy --all-targets -- -D warnings` must stay clean; `cargo fmt --check` clean.
- Never dispatch a reviewer subagent (AGENTS.md hard rule). Self-review inline.
- Don't commit; the executor commits per-task with short scoped messages (no "AGENTS" in a message).
- SQLite schema changes must be additive or guarded (`CREATE TABLE IF NOT EXISTS`); existing `data/autobees.sqlite` must keep working.

## Review Focus

1. **Worker with no spend tracker** (`spend = None`) must record `cost = "0"` and `tokens = 0`, not panic or underflow.
2. **Restart mid-shadow-window** must abandon the candidate and never promote on half a window (window state is in-memory only).
3. **Closed-trade cadence must be restart-safe**: the count comes from `queen_trades`, so a restart must not reset the cadence and cause double-fire. `last_evolved` compares against the DB count.
4. **Thesis `add` must not duplicate**, and `close` must set `closed = 1`, never delete the row.
5. **A candidate that produces only holds** (zero trades) must not be promoted — expectancy 0 must not beat the live book.
6. **`usefulness` must not divide by zero** when `uses` is 0.
7. **A worker that hits the pool cap or deadline** still gets a `queen_workers` row with a truthful `outcome`; `memo_id` must only be set when a memo was actually written.

---

## Phase A — Data correctness and dead-code removal

### Task 1: Persist structured theses

**Files:**
- Modify: `src/agent/loop.rs` (the fill-application loop, ~lines 410–470)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `Memory::upsert_thesis(&Thesis)`, `Memory::close_thesis(&str)` (already exist, `src/agent/memory.rs:222,266`); `QueenIntent` fields `action`, `coin`, `side`, `thesis`, `invalidation`, `edge_class` (`src/agent/types.rs:74`).
- Produces: `queen_thesis` rows for every open/add, `closed = 1` on close/trim-to-flat. `snapshot.theses` and `context_pack`'s `OPEN THESES` become non-empty.

- [ ] **Step 1: Write the failing test** in `tests/loop.rs`

```rust
#[tokio::test]
async fn open_upserts_thesis_and_close_closes_it() {
    // build a QueenLoop (same harness as `hold_journalled`) with a maker that
    // first returns one open BTCUSDT intent (side Long, thesis "breakout",
    // invalidation "below 80k", edge_class Trend), then one close intent.
    // run queen.cycle(&Venue, Decimal::from(1_000)).await twice.
    // assert memory.open_theses().unwrap().len() == 1 after open;
    // assert the row has side "long" and thesis "breakout";
    // assert memory.open_theses().unwrap().is_empty() after close;
    // assert memory.thesis_by_coin("BTCUSDT").unwrap().unwrap().closed == true;
}
```

- [ ] **Step 2: Run it to verify failure**

Run: `cargo test --test loop open_upserts_thesis_and_close_closes_it`
Expected: FAIL — `open_theses()` returns empty (writer not wired).

- [ ] **Step 3: Wire the writer in `src/agent/loop.rs`**

In the block where a `clamped: QueenIntent` is applied and the journal `"thesis"` entry is written (the `if applied.is_ok()` / fill block), add: for `Action::Open | Action::Add`, call `self.memory.upsert_thesis(&Thesis { id: 0, coin, side, thesis: clamped.thesis.clone(), invalidation: clamped.invalidation.clone(), edge_class: clamped.edge_class.as_str().into(), created: 0, closed: false })`; for `Action::Close | Action::Trim`, call `self.memory.close_thesis(coin)`. `side` is `"long"` for `Side::Long`, `"short"` for `Side::Short`. `created: 0` is fine — `upsert_thesis` must be updated to set `now()` when `created == 0` (mirror `save_playbook_version`).

- [ ] **Step 4: Run the test to verify it passes**

Run: `cargo test --test loop`
Expected: PASS, and `cargo test --test memory` (upsert path) still PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/memory.rs tests/loop.rs
git commit -m "feat(agent): persist structured theses on open/add and close"
```

### Task 2: Persistent closed-trade count for cadence and dashboard

**Files:**
- Modify: `src/agent/memory.rs` (add `closed_count`), `src/agent/loop.rs` (cadence + snapshot)
- Test: `tests/loop.rs`, `tests/memory.rs`

**Interfaces:**
- Produces: `Memory::closed_count(&self) -> rusqlite::Result<i64>` returning `SELECT COUNT(*) FROM queen_trades`. Replaces the in-memory `AtomicU64 closed_trades` as the single source of truth.

- [ ] **Step 1: Write the failing test**

In `tests/memory.rs`: `closed_count_reflects_recorded_trades` — after `record_trade` twice, `closed_count() == 2`. In `tests/loop.rs`: extend the close test to assert `snapshot.closed_trades == 1` and that a *second* `QueenLoop` built on the same `Memory` also reports `1` (restart-safe).

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --test memory closed_count --test loop`
Expected: FAIL — `closed_count` not defined.

- [ ] **Step 3: Implement `Memory::closed_count` and rewire `loop.rs`**

Add the method. In `QueenLoop`, remove the `closed_trades: AtomicU64` field and its `fetch_add` on close; compute `let closed = self.memory.closed_count().unwrap_or(0) as u64` for `cadence_due`, and set `snap.closed_trades = closed as usize`. Keep `last_evolved: AtomicU64` unchanged (compare against `closed`).

- [ ] **Step 4: Run tests**

Run: `cargo test --test memory --test loop --test gate --test replay --test e2e_agent`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/agent/loop.rs tests/memory.rs tests/loop.rs
git commit -m "fix(agent): derive closed-trade count from queen_trades"
```

### Task 3: Worker record plumbing (tokens, cost, memo_id)

**Files:**
- Modify: `src/agent/workers.rs` (`WorkerMemo`, `BrainWorkerService::spawn`, `record_memo`), `src/agent/memory.rs` (`put_memo`)
- Test: `tests/workers.rs`, `tests/memory.rs`

**Interfaces:**
- Produces: `WorkerMemo` gains `tokens: u64` and `cost: Decimal` (both `Default`). `put_memo` now also sets `queen_workers.memo_id`.

- [ ] **Step 1: Write the failing tests**

In `tests/workers.rs`: `worker_records_actual_tokens_and_cost` — a `BrainWorkerService` with a `SpendTracker` (nonzero in/out rates) and a scripted transport; after `spawn`, assert the returned `WorkerMemo.tokens > 0` and `cost > 0`, and that a `queen_workers` row has the same `tokens`/`cost`. In `tests/memory.rs`: `put_memo_links_memo_id` — after `record_worker` + `put_memo`, `queen_workers.memo_id` equals the memo id.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --test workers --test memory`
Expected: FAIL — fields absent / `memo_id` stays `NULL`.

- [ ] **Step 3: Implement**

In `BrainWorkerService::spawn`, inside the async closure, snapshot `spend.spent()` and `spend.tokens()` before `brain.run`, then set `memo.tokens = after - before`, `memo.cost = spent_after - spent_before` (both `0` when `spend` is `None`). In `record_memo`, write `tokens: i64::try_from(memo.tokens).unwrap_or(i64::MAX)` and `cost: memo.cost.to_string()`. In `put_memo`, add `UPDATE queen_workers SET memo_id = ?1 WHERE id = ?2` after the insert. Update the two existing `WorkerMemo { .. }` constructions and `WorkerMemo::ok` for the new `Default` fields.

- [ ] **Step 4: Run tests**

Run: `cargo test --test workers --test memory --test tools --test e2e_agent`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/workers.rs src/agent/memory.rs tests/workers.rs tests/memory.rs
git commit -m "feat(agent): record worker token usage, cost, and memo link"
```

### Task 4: Compute `usefulness`; remove dead readiness

**Files:**
- Modify: `src/agent/memory.rs` (`bump_tool`), `src/agent/metrics.rs` (delete `Readiness` + `readiness`), `src/agent/loop.rs` (remove ad-hoc `"readiness"` JSON block, keep `edge_attribution`/`calibration`)
- Test: `tests/memory.rs`, `tests/metrics.rs`

**Interfaces:**
- Produces: `queen_tool_stats.usefulness` = `hits / uses` (REAL). `metrics::readiness`/`Readiness` gone.

- [ ] **Step 1: Write the failing test**

In `tests/memory.rs`: `tool_stats_track_usefulness` — call `bump_tool("market", true)` three times and `bump_tool("market", false)` once; assert the `market` row has `uses == 4`, `hits == 3`, `usefulness == 0.75`. In `tests/metrics.rs`: remove the `readiness` usage if any (there is none — `readiness` is untested); instead assert the file still compiles with `edge_attribution` tests intact.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --test memory tool_stats_track_usefulness`
Expected: FAIL — `usefulness` stays `0`.

- [ ] **Step 3: Implement**

Change `bump_tool`'s upsert to `ON CONFLICT(tool,regime) DO UPDATE SET uses = uses + 1, hits = hits + ?2, usefulness = (hits + ?2) * 1.0 / (uses + 1)`. Delete `Readiness` struct and `readiness` fn from `metrics.rs`. In `loop.rs` `archive_metrics`, drop the `"readiness"` JSON object (leave `"edge_attribution"` and `"calibration"`).

- [ ] **Step 4: Run tests**

Run: `cargo test --test memory --test metrics --test loop`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/memory.rs src/agent/metrics.rs src/agent/loop.rs tests/memory.rs tests/metrics.rs
git commit -m "feat(agent): track tool usefulness; drop dead readiness"
```

### Task 5: Delete dead code

**Files:**
- Modify: `src/agent/workers.rs` (delete `read_only_call`, `WorkerPool::available`), `src/ledger.rs` (delete `risk_at_stops`), `src/snapshot.rs` (delete `from_ledger`), `src/exchange/types.rs` (delete `ExchangeApi` + blanket impl), `src/archive.rs` (delete `root`)
- Test: `tests/workers.rs` (remove `read_only_call` tests), `tests/binance.rs`, `tests/replay.rs` (repoint `with_ledger` tests if needed — keep `with_ledger`, it is test-support)

**Interfaces:**
- Consumes: none.
- Produces: removal of symbols listed above. `read_only_call` is replaced by the existing `ctx.worker && is_write` gate in `call_inner` — behavior unchanged.

- [ ] **Step 1: Remove the symbols**

Delete the six functions/impls listed. In `tests/workers.rs`, delete the three `read_only_call` tests and the `use ... read_only_call` import.

- [ ] **Step 2: Build and test to verify no dangling references**

Run: `cargo test --all-targets && cargo clippy --all-targets -- -D warnings`
Expected: PASS/clean. Any remaining reference is a compile error to fix.

- [ ] **Step 3: Commit**

```bash
git add src/agent/workers.rs src/ledger.rs src/snapshot.rs src/exchange/types.rs src/archive.rs tests/workers.rs
git commit -m "refactor(agent): remove dead code"
```

---

## Phase B — Playbook evolution loop

### Task 6: Extend `DecisionMaker` for proposal and candidate decisions

**Files:**
- Modify: `src/agent/loop.rs` (`DecisionMaker` trait), `src/agent/runtime.rs` (`BrainMaker` impls)
- Test: `tests/brain.rs` (default methods), `tests/loop.rs` (a maker using defaults still compiles/behaves)

**Interfaces:**
- Produces:
  - `#[async_trait] pub trait DecisionMaker` gains two default methods:
    - `async fn decide_under(&self, ctx: &ToolCtx<'_>, playbook: &str) -> QueenDecision { self.decide(ctx).await }`
    - `async fn propose_playbook(&self, _ctx: &ToolCtx<'_>) -> Option<String> { None }`
  - `BrainMaker` overrides `decide_under` (build `session.system` as `SYSTEM + MEMORY` then append `\n\nCANDIDATE PLAYBOOK (follow this instead of the active one):\n{playbook}`) and `propose_playbook` (run the brain once with a proposal prompt and return the trimmed content as the body, or `None` on transport failure).
  - `HoldMaker` keeps the defaults (returns `hold`/`None`), so evolution is inert when the brain is disabled.

- [ ] **Step 1: Write the failing test**

In `tests/brain.rs`: `decide_under_injects_candidate_into_system` — a `FakeTransport` whose `complete` captures the messages; call `brain` via a thin `BrainMaker`-equivalent path, or (simpler) assert `ChatToolBrain::run` is not touched and a stub `DecisionMaker` default returns `decide`'s result. The concrete assertion: a `DecisionMaker` implementor that does *not* override `decide_under` returns the same `QueenDecision` as `decide`.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --test brain decide_under_injects_candidate_into_system`
Expected: FAIL — method doesn't exist.

- [ ] **Step 3: Implement the trait methods and `BrainMaker` overrides**

Note the `BrainMaker.decide` already builds `session.system` from `SYSTEM` + `context_pack`; factor the "build system + run" into a private helper `run_with_system(&self, ctx, system: &str) -> QueenDecision` so `decide`, `decide_under`, and `propose_playbook` share it. `propose_playbook` uses a `PROPOSE_SYSTEM` prompt (new `const` in `runtime.rs`) and returns the model's final content as the body.

- [ ] **Step 4: Run tests**

Run: `cargo test --test brain --test loop --test gate`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/runtime.rs tests/brain.rs tests/loop.rs
git commit -m "feat(agent): DecisionMaker proposal and candidate hooks"
```

### Task 7: Shadow A/B runner and promotion metrics

**Files:**
- Modify: `src/agent/evolution.rs` (`build_promo_metrics`, `ShadowWindow` state + `record`/`evaluate` helpers)
- Test: `tests/evolution.rs`

**Interfaces:**
- Consumes: `shadow_run` (exists), `ShadowResult`, `PromoMetrics` (exists).
- Produces:
  - `pub fn build_promo_metrics(live: &ShadowResult, cand: &ShadowResult) -> PromoMetrics` — sets `candidate_expectancy = cand.pnl / max(cand.trades,1)`, `current_expectancy = live.pnl / max(live.trades,1)`, `candidate_drawdown = cand.max_drawdown`, `current_drawdown = live.max_drawdown`, `calibration_delta = 0.0`, `selectivity_delta = 0.0`, `edge_thesis_edit = false`, `shifted_window_win = cand.pnl > live.pnl`.
  - `pub struct ShadowWindow { pub version: u32, pub live: Vec<QueenIntent>, pub cand: Vec<QueenIntent>, pub marks: Vec<HashMap<String, Decimal>>, pub max: usize }` with `fn is_full(&self) -> bool`, `fn record(&mut self, live: &QueenDecision, cand: &QueenDecision, marks: HashMap<String, Decimal>)`, `fn evaluate(&self, start_cash: Decimal) -> (ShadowResult, ShadowResult)` (calls `shadow_run` for each side with `trades = max`).

- [ ] **Step 1: Write the failing tests**

In `tests/evolution.rs`:
- `build_promo_metrics_prefers_higher_pnl` — live pnl 10, cand pnl 30 → `shifted_window_win == true` and `candidate_expectancy > current_expectancy`.
- `shadow_window_is_full_and_evaluates` — a `ShadowWindow { max: 2 }` after two `record` calls reports `is_full()`, and `evaluate` replays the two intents against the two marks (reuse `shadow_run` semantics asserted in existing tests).

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --test evolution`
Expected: FAIL — symbols absent.

- [ ] **Step 3: Implement in `src/agent/evolution.rs`**

Implement the three items. `evaluate` reuses `shadow_run(version, trades, intents, marks, start_cash)` for both live and candidate.

- [ ] **Step 4: Run tests**

Run: `cargo test --test evolution`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/agent/evolution.rs tests/evolution.rs
git commit -m "feat(agent): shadow window and promotion metrics"
```

### Task 8: Wire evolution into the loop

**Files:**
- Modify: `src/agent/loop.rs` (`QueenLoop` gains `shadow: Mutex<Option<ShadowWindow>>`; cadence propose; per-cycle shadow record; evaluate + promote), `src/agent/runtime.rs` (construct loop with the new field)
- Test: `tests/loop.rs`

**Interfaces:**
- Consumes: `DecisionMaker::propose_playbook` / `decide_under` (Task 6), `ShadowWindow` + `build_promo_metrics` + `promote` + `propose_playbook_edit` + `cadence_due` (Tasks 2, 7; `src/agent/evolution.rs`), `Memory::save_playbook_version`.
- Produces: a working propose→shadow→promote→activate cycle; `queen_playbook` gains an active row on promote; `snapshot.shadow` becomes a truthful status string.

- [ ] **Step 1: Write the failing test**

In `tests/loop.rs`: `evolution_promotes_a_better_candidate` — a `LoopConfig` with `evolve_trades = 1`, `shadow_trades = 2`; a `DecisionMaker` stub whose `propose_playbook` returns a body and whose `decide_under` returns a *winning* close/open pair while `decide` returns holds; seed one closed trade via `memory.record_trade`. Run two cycles. Assert `memory.current_playbook().unwrap().active == true` and `version > 0`.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --test loop evolution_promotes_a_better_candidate`
Expected: FAIL — no promotion path.

- [ ] **Step 3: Implement the loop wiring**

Add `shadow: std::sync::Mutex<Option<ShadowWindow>>` to `QueenLoop`. In `cycle`, after `record_decision` and before applying fills:
- If cadence due (`cadence_due(closed, evolve_trades)` and `last_evolved != closed`): call `maker.propose_playbook(&ctx)`; if `Some(body)`, `propose_playbook_edit(memory, body, "queen proposal at cadence", &[])` → `version`, set `shadow = Some(ShadowWindow::new(version, shadow_trades))`; store `last_evolved = closed`. Publish `playbook_change { status: "shadow_started", version }`.
- If `shadow` is `Some(w)` and not full: compute the candidate decision `maker.decide_under(&ctx, &candidate_body)` (need the body — store it in the window or re-read the inactive version), record live+candidate intents and current marks. On `w.is_full()`: `(live, cand) = w.evaluate(start_cash)`; `promote(version, current, &build_promo_metrics(&live, &cand))`; on `Promote`, `save_playbook_version(active=true)` for `version`; publish `playbook_change { status: "promoted" | "discarded", version }`; clear `shadow`.

Guard: if the candidate body produced no trades (`cand.trades == 0`), discard (Review Focus #5). If the engine restarts, `shadow` is empty → candidate abandoned safely.

- [ ] **Step 4: Run the full suite**

Run: `cargo test --all-targets && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS/clean.

- [ ] **Step 5: Commit**

```bash
git add src/agent/loop.rs src/agent/runtime.rs tests/loop.rs
git commit -m "feat(agent): wire playbook propose→shadow→promote→activate"
```

---

## Self-Review

- **Spec coverage:** thesis (§2.1) → Task 1; evolution/shadow/promote (§8.8) → Tasks 6–8; readiness/dashboard (§9) → Task 2 (count) + Task 4 (drop dead `readiness`); memory retrieval (§4) → Task 1 (theses feed `context_pack`). All audit findings A–E map to a task. Out of scope (explicit): live stop/TP fill reconciliation (paper-only bot), `regime` attribution (single regime by design), `snapshot.started_at` rendering (cosmetic).
- **Step scan:** each step names the test, the exact signature/field, or the exact SQL; no "handle edge cases" placeholders remain.
- **Type consistency:** `WorkerMemo.tokens: u64` / `cost: Decimal` are produced in Task 3 and consumed by `record_memo` in the same task. `ShadowWindow`/`build_promo_metrics` signatures are fixed in Task 7 and referenced unchanged in Task 8. `Memory::closed_count -> i64` produced in Task 2 and cast to `u64`/`usize` at the two use sites.
- **Review Focus:** #1 (no spend) → Task 3 step 3; #2 (restart) → Task 8 step 3; #3 (cadence restart-safe) → Task 2 step 3; #4 (no dup/close) → Task 1 step 3; #5 (all-hold candidate) → Task 8 step 3; #6 (div-zero) → Task 4 step 3; #7 (cap/deadline memo_id) → Task 3 step 3.
- **Proportion:** the plan names decisions the implementer cannot derive (exact fields, SQL, trait signatures, thresholds) and omits bodies the tests already determine.
