# Hive Castes — Queen allocates, workers sense, the guard exits

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **House rule (this repo's AGENTS.md overrides skills):** never dispatch a `reviewer` subagent. Self-review inline. Each task still ends with its own test cycle and commit.
>
> **Rust skills:** coding-guidelines (naming, error handling, newtypes) and domain-fintech (money is `Decimal`, never `f64`; ratios are `f64`) are loaded. Follow them.

**Goal:** Restructure the decision path so the three hive roles are explicit and enforced: the Queen's only privilege is allocating risk (opening/sizing), workers do all sensing through a fixed per-channel fan-out (no discretionary hiring), and a deterministic close-only guard owns every exit — closing the paper-mode gap where nothing currently stops a losing position.

**Architecture:** A deterministic `Guard` flattens any position whose `stop_px` is breached, independent of the model, in both paper and live. A `Channel` fan-out commissions one worker per evidence source (price, positioning, flow, self-history) every cycle and feeds their numeric memos into the Queen's context and into a pure evidence-combination function. That function produces an `EvidenceReport` that clamps `size_usd` (quorum sizing) and vetoes entries against the channel consensus. Supersedure replaces the Queen's self-directed playbook edit with a calibration-gated, code-promoted proposal.

**Tech Stack:** Rust edition 2024 (`rust-version = "1.85"`), tokio, `rust_decimal`, rusqlite, thiserror; the existing `src/agent/` layer (no new dependencies).

**Spec:** `docs/2026-10-18-autonomous-agent-design.md` (the underlying contracts — §8.3 workers, §8.5 triggers, §8.6 validation, §8.8 evolution) plus the hive-role mapping below, which this plan pins into code. Read both.

**Reference design (hive mapping):**

| Hive | AutoBees | This plan |
|---|---|---|
| Queen = eggs + pheromone, never senses, never exits | Sole authority to open/size; writes theses + journal | Task 7 |
| One worker caste, role by assignment | One `WorkerSpec`; role = tool subset + question | Task 3 |
| Quorum over independent evidence | Numeric channel signals combined by a pure function | Tasks 5, 6 |
| Guards are a shift with narrow authority | Close-only, deterministic, no LLM | Tasks 1, 2 |
| Drones evicted when unproductive | Guard closes stop-breached positions | Tasks 1, 2 |
| Supersedure: workers replace a failing queen | Calibration-gated, code-promoted playbook change | Task 8 |

---

## Global Constraints

- Rust 2024, `rust-version = "1.85"`, `unsafe_code = "warn"`, `clippy::all` + `clippy::pedantic` warn. One binary crate `autobees`.
- **Money and prices are `rust_decimal::Decimal`** (never `f64`); ratios — leverage, confidence, ATR multiples, probabilities, stance signals — are `f64` or `i8`.
- The guard is the only code that may place a close without a prior `QueenDecision`. It is read-only with respect to everything except `exec.place` of reduce-only closes.
- Workers stay read-only (`is_write()` refused when `ctx.worker`); the fan-out changes *when* they run, not *what* they may do.
- `AGENT_ENABLED=false` remains byte-identical to the disabled path: no guard, no fan-out, no change to boot.
- No LLM may sit in the exit path: the guard is arithmetic over `stop_px`; channel *verdicts* are advisory and reach the book only through the Queen's decision.
- A worker timeout is a `missing` memo, never a block; a `missing` channel contributes no signal (fail-open to the Queen, fail-closed to new size).
- No secrets in the repo; everything emitted passes `redact()`.

### Module map (delta only)

```
src/agent/
  guard.rs      NEW  deterministic stop-breached flattening
  channels.rs   NEW  Channel enum + WorkerSpec templates + collect
  sizing.rs     NEW  EvidenceReport, evidence_score, size_multiplier
  loop.rs       MOD  run guard each tick; fan-out before decide; apply sizing
  runtime.rs    MOD  wire Guard; turn worker fan-out on
  config.rs     MOD  AGENT_SELF_EDIT default -> false; AGENT_WORKER_TOKENS default -> 6000; add AGENT_SUPERSEDE_BRIER
  memory.rs     MOD  context_pack includes recent worker memo findings
tests/
  guard.rs      NEW
  channels.rs   NEW
  sizing.rs     NEW
```

---

## Review Focus

The design below is a vision; these five inputs are most likely to bite a user and are pinned by tests:

1. **A position whose `stop_px` is `None`** must never be closed by the guard (no stop = no reflex; the Queen or the venue decides). → Task 1.
2. **A short position** must breach on `mark >= stop_px`, not the long rule `mark <= stop_px`; and a close must use the *opposite* side (`Long`→`Short`, `Short`→`Long`), since `apply_fill` adds on same-side fills. → Task 1.
3. **A channel worker that times out** must be a `missing` memo that contributes no signal — not a `bias = -1` that vetoes a valid entry. → Task 6.
4. **A Queen that proposes a size while every channel is neutral** must be clamped to zero new size (no evidence, no new risk), but must still be allowed to close. → Tasks 6, 7.
5. **`AGENT_SELF_EDIT=false` must not freeze the playbook** — a degraded calibration score must still open the supersedure path; the gate changes from "self-directed" to "calibration-triggered". → Task 8.

---

## Phase 1 — The guard (exit authority)

### Task 1: Deterministic stop-breach guard

**Files:**
- Create: `src/agent/guard.rs`, `tests/guard.rs`

**Interfaces:**
- Produces:
  - `fn stop_breached(pos: &Position, mark: Decimal) -> bool` — `qty > 0` (long): `mark <= stop_px`; `qty < 0` (short): `mark >= stop_px`; `stop_px == None` → `false`.
  - `fn close_order(pos: &Position) -> OrderReq` — the **exit side** (opposite of `pos.side`: `Long`→`Short`, `Short`→`Long`), `notional = pos.qty.abs() * pos.entry` (entry-based, so it always equals the venue's `position_size` and the reduce-only check cannot reject it), `leverage = pos.leverage`, `stop_px = None`, `take_profit_px = None`, `reduce_only = true`. No mark parameter: the close sizes off `entry`.
  - `struct Guard { exec: Arc<dyn Executor> }` with `async fn run(&self, ledger: &Ledger, marks: &HashMap<String, Decimal>) -> Vec<Fill>` — for every position where `stop_breached(pos, marks[symbol])`, build `close_order(pos)`, `exec.place(..)`, and collect the fills. Never opens; never closes a `None`-stop position. Does not go through `physical_validate` or `to_order` — it is already constrained to a full-position reduce-only close, so it builds `OrderReq` directly.
- Consumes: `src/ledger.rs` `Position`/`Ledger`; `src/exchange/types.rs` `Executor`/`Fill`/`OrderReq`/`Side`; `src/ledger.rs` `Side::signum`/`Signed` for the exit-side flip.

- [ ] **Step 1: Write failing tests** `tests/guard.rs`
  - `long_breaches_on_mark_below_stop` — `qty=+1`, `stop_px=Some(100)`, `mark=99` → `stop_breached` true; `mark=101` → false.
  - `short_breaches_on_mark_above_stop` — `qty=-1`, `stop_px=Some(100)`, `mark=101` → true; `mark=99` → false.
  - `no_stop_never_breaches` — `stop_px=None`, any mark → false.
  - `close_uses_exit_side` — a `Long` position → `close_order` has `side == Side::Short`, `reduce_only == true`; a `Short` position → `side == Side::Long`.
  - `guard_closes_breached_only` — a `Guard` with a recording `Executor`: two positions, one breached (`stop_px=Some(100)`) and one with `stop_px=None` → exactly one `place` call, `reduce_only=true`, the `None`-stop position untouched.
- [ ] **Step 2: Run** `cargo test --test guard` → FAIL (no module).
- [ ] **Step 3: Implement** `guard.rs`. Pure predicates first (`stop_breached`, `close_order`), then `Guard::run`. The exit-side flip is the only sign decision touching money direction; both directions are pinned above.
- [ ] **Step 4: Run** `cargo test --test guard` → PASS.
- [ ] **Step 5: Commit** `feat(agent): deterministic stop-breach guard`

### Task 2: Wire the guard into the loop (paper + live)

**Files:**
- Modify: `src/agent/loop.rs` (call `guard.run` every tick, before the `due`/cycle block; initialise `guard: None` in `new()`), `src/agent/runtime.rs` (construct `Guard` and attach it)

**Interfaces:**
- Produces:
  - `QueenLoop` gains a field `guard: Option<Guard>` (initialised to `None` in `QueenLoop::new`) and a builder `with_guard(mut self, guard: Guard) -> Self`.
  - In `run()`, after refreshing `self.marks` for held symbols and before the `if due { cycle() }` block, call `self.guard.run(&ledger, &marks)`; log each fill; apply each `Fill` to the ledger (`apply_fill`) exactly as `cycle()` does, and persist the paper ledger snapshot after each close.
- Consumes: Task 1 `Guard`; `src/ledger.rs` `Ledger::apply_fill`; `src/agent/memory.rs` `save_ledger`.

- [ ] **Step 1: Write failing tests** `tests/loop.rs` (extend)
  - `guard_runs_before_cycle` — a loop with a breached position and a recording executor: on one tick, the close `Fill` is recorded *before* any `cycle` decision; the position is gone afterward.
  - `guard_inert_when_disabled` — `AGENT_ENABLED=false` never constructs a `Guard` (assert in `runtime`), boot stays the reference line.
- [ ] **Step 2: Run** `cargo test --test loop` → FAIL.
- [ ] **Step 3: Implement** the field, builder, and the per-tick call in `run()`. Reuse the existing `apply_fill` + paper-snapshot path so ledger persistence is identical to the trade path.
- [ ] **Step 4: Run** `cargo test --test loop` → PASS.
- [ ] **Step 5: Commit** `feat(agent): run guard every tick before the cycle`

---

## Phase 2 — Channel fan-out (distributed sensing)

### Task 3: Channel enum and worker specs

**Files:**
- Create: `src/agent/channels.rs`, `tests/channels.rs`

**Interfaces:**
- Produces:
  - `enum Channel { PriceStructure, Positioning, Flow, SelfReview }`.
  - `fn spec_for(ch: Channel, coin: &str) -> WorkerSpec` — a `WorkerSpec { name, question, tools, budget_tokens, deadline_ms }` per channel with a fixed question and tool subset, and a required numeric output key:
    - `PriceStructure` → `tools: [Market, Indicators]`, key `trend` in `{-1,0,1}`.
    - `Positioning` → `tools: [Funding, OpenInterest]`, keys `funding_sign` in `{-1,0,1}`, `oi_delta_sign` in `{-1,0,1}`.
    - `Flow` → `tools: [News]`, key `news_sentiment` in `{-1,0,1}`.
    - `SelfReview` → `tools: [History, Calibration]`, key `calibration_ok` in `{0,1}`.
  - `fn coin_channels() -> Vec<Channel>` — the three per-coin channels (`PriceStructure`, `Positioning`, `Flow`); `SelfReview` is per-decision, not per-coin.
- Consumes: `src/agent/workers.rs` `WorkerSpec`; `src/agent/tools.rs` `ToolName`.

- [ ] **Step 1: Write failing tests** `tests/channels.rs`
  - `every_channel_has_a_spec` — `spec_for` returns a non-empty question and non-empty tool list for all four channels.
  - `channel_tools_are_read_only` — every tool in every spec satisfies `!tool.is_write()`.
  - `price_structure_asks_for_trend` — the `PriceStructure` question names the `trend` key.
- [ ] **Step 2: Run** `cargo test --test channels` → FAIL.
- [ ] **Step 3: Implement** `channels.rs` as data (no I/O): the enum, `spec_for`, `coin_channels`. Each `name` is a fixed string (e.g. `price-structure`), but `evidence_report` keys off the numeric `numbers` keys, never the memo name.
- [ ] **Step 4: Run** `cargo test --test channels` → PASS.
- [ ] **Step 5: Commit** `feat(agent): channel enum + worker spec templates`

### Task 4: Fan-out collection and memo injection

**Files:**
- Modify: `src/agent/loop.rs` (collect memos before `decide`, inject into the maker's context), `src/agent/runtime.rs` (pass a `MEMOS:` block into the system prompt)

**Interfaces:**
- Produces:
  - `async fn collect(service: &dyn WorkerService, specs: &[WorkerSpec], max_workers: usize, ctx: &ToolCtx<'_>) -> Vec<WorkerMemo>` — runs the specs concurrently with `tokio::task::JoinSet`, capped at `max_workers` (= `ctx.max_workers`, so it honours `AGENT_WORKERS_PER_DECISION`), returns every memo including `missing` ones, never errors. No `futures` crate: use `tokio` only.
  - The Queen's system prompt gains a `MEMOS:\n- <name>: <findings>` block built from the collected memos, so the Queen reads channel findings before deciding.
- Consumes: Task 3 `spec_for`/`coin_channels`; `src/agent/workers.rs` `WorkerService`/`WorkerMemo`; `src/agent/tools.rs` `ToolCtx`.

- [ ] **Step 1: Write failing tests** `tests/loop.rs` (extend)
  - `memos_injected_before_decide` — a recording maker captures the `MEMOS:` block from its system prompt; assert it contains the channel names.
  - `missing_memo_still_collected` — a worker service that times out one spec still returns a `Vec` of the correct length with that memo `missing=true`.
- [ ] **Step 2: Run** `cargo test --test loop` → FAIL.
- [ ] **Step 3: Implement** `collect` with a `JoinSet` and a `max_workers` guard, and the memo-block formatting in `runtime.rs`.
- [ ] **Step 4: Run** `cargo test --test loop` → PASS.
- [ ] **Step 5: Commit** `feat(agent): channel fan-out + memo injection`

### Task 5: Persist memo findings into the context pack + worker budget

**Files:**
- Modify: `src/agent/memory.rs` (add `recent_memos` and include it in `context_pack`), `src/config.rs` (default `AGENT_WORKER_TOKENS` 2000 → 6000), `.env.example`

**Interfaces:**
- Produces:
  - `fn recent_memos(&self, n: usize) -> Result<Vec<WorkerMemo>>` on `Memory` — built from `queen_worker_memos` joined to `queen_workers`; `findings` and `confidence` are populated, `numbers` is empty (numbers are live-only, not persisted).
  - `context_pack` gains a `RECENT WORKER MEMOS:` section (last `n` memo findings), so research compounds across cycles instead of evaporating after the spawn cycle.
- Consumes: the `queen_workers` / `queen_worker_memos` tables (already in `src/db.rs`).

- [ ] **Step 1: Write failing tests** `tests/memory.rs` (extend)
  - `recent_memos_returns_latest` — record 2 memos, `recent_memos(1)` returns the newest, with its findings text.
  - `context_pack_includes_memos` — after recording a memo, `context_pack(None, 4000)` contains the memo's findings.
- [ ] **Step 2: Run** `cargo test --test memory` → FAIL.
- [ ] **Step 3: Implement** `recent_memos` and the `context_pack` section; flip the `AGENT_WORKER_TOKENS` default to `6000` so workers reach the 6-step ceiling (`steps = budget_tokens / 512`).
- [ ] **Step 4: Run** `cargo test --test memory` → PASS.
- [ ] **Step 5: Commit** `feat(agent): persist worker memo findings into context; raise worker budget`

---

## Phase 3 — Quorum sizing (allocation follows evidence)

### Task 6: Evidence report and conflict gate

**Files:**
- Create: `src/agent/sizing.rs`, `tests/sizing.rs`

**Interfaces:**
- Produces:
  - `struct EvidenceReport { coin: String, score: i32, conflicting: bool }`.
  - `fn evidence_report(coin: &str, memos: &[WorkerMemo]) -> EvidenceReport` — reads the channel numeric keys (`trend`, `funding_sign`, `oi_delta_sign`, `news_sentiment`) from `WorkerMemo.numbers`, keyed by number presence, not memo name. A `missing` memo or absent key is neutral. Each present key contributes its **sign** (`v > 0.0` → `+1`, `v < 0.0` → `-1`, else `0`). `score` is the sum; `conflicting` is true when two per-coin signals point opposite directions (e.g. `trend = 1` and `funding_sign = -1`).
  - `fn conflicts_with(rep: &EvidenceReport, side: Side) -> bool` — `rep.conflicting`, or the summed `score` sign opposes `side`.
- Consumes: `src/agent/workers.rs` `WorkerMemo`; `src/exchange/types.rs` `Side`.

- [ ] **Step 1: Write failing tests** `tests/sizing.rs`
  - `missing_memo_is_neutral` — a memo with `missing=true` and no keys contributes 0 and never `conflicting`.
  - `opposing_channels_conflict` — `trend=1`, `funding_sign=-1` → `conflicting=true`.
  - `score_sums_directional_keys` — `trend=1`, `funding_sign=1`, `oi_delta_sign=1` → `score=3`, `conflicting=false`.
  - `side_opposes_score` — `score=-2` with `side=Long` → `conflicts_with` true.
- [ ] **Step 2: Run** `cargo test --test sizing` → FAIL.
- [ ] **Step 3: Implement** `sizing.rs` as pure functions over `WorkerMemo.numbers`. The `f64`→sign step is `v > 0.0` / `v < 0.0` / else — no truncation of fractional values.
- [ ] **Step 4: Run** `cargo test --test sizing` → PASS.
- [ ] **Step 5: Commit** `feat(agent): evidence report + conflict gate`

### Task 7: Apply sizing to open/add, never to close

**Files:**
- Modify: `src/agent/loop.rs` (clamp `size_usd` on `open`/`add` via `evidence_report` **before** `physical_validate`, skip conflicted/zero entries; `close`/`trim` pass through untouched)

**Interfaces:**
- Produces:
  - `fn size_multiplier(score: i32) -> Decimal` — `score >= 3` → `1`, `2` → `0.5`, `<= 1` → `0`.
  - In `cycle()`, for each `Open`/`Add` intent: compute the report for the coin; if `conflicts_with(intent.side)` or `size_multiplier(report.score) == 0`, skip the action and journal the veto (`hold` kind, reason `evidence veto: <coin>`); otherwise multiply `size_usd` by the multiplier and round down to lot size. Apply this **before** `physical_validate`, so a zero/negative notional never reaches `exec.place`. `Close`/`Trim` are never touched.
- Consumes: Task 6 `evidence_report`/`conflicts_with`/`size_multiplier`; `src/agent/validate.rs`.

- [ ] **Step 1: Write failing tests** `tests/sizing.rs` (extend)
  - `neutral_evidence_zeroes_new_size` — `score=0` → `size_multiplier` returns `0`, so a new `open` becomes a no-op.
  - `strong_evidence_keeps_size` — `score=3` → multiplier `1`.
- [ ] **Step 2: Write a cycle-level test** `tests/loop.rs` (extend)
  - `close_executes_under_neutral_evidence` — a `Close` intent with `score=0` still executes (sizing applies to `Open`/`Add` only).
- [ ] **Step 3: Run** `cargo test --test sizing` → FAIL.
- [ ] **Step 4: Implement** the multiplier and the `cycle()` clamp/skip.
- [ ] **Step 5: Run** `cargo test --test sizing && cargo test --test loop` → PASS.
- [ ] **Step 6: Commit** `feat(agent): quorum sizing on open/add`

---

## Phase 4 — Supersedure

### Task 8: Calibration-gated playbook promotion, self-edit off

**Files:**
- Modify: `src/config.rs` (default `AGENT_SELF_EDIT` `true` → `false`; add `AGENT_SUPERSEDE_BRIER` default `0.35`), `.env.example`, `src/agent/loop.rs` (add `supersede_brier` to `LoopConfig`; rewire the gate), `src/agent/runtime.rs` (populate `supersede_brier` in `init`)

**Interfaces:**
- Produces:
  - `fn supersede_due(brier: f64, threshold: f64) -> bool` — `brier >= threshold`.
  - `Config` gains `agent_supersede_brier: f64`; `LoopConfig` gains `supersede_brier: f64` (default `0.35`), populated from `Config` in `runtime::init`.
  - The playbook-proposal gate in `loop.rs` (currently `if self.cfg.self_edit { cadence_due(..) .. }`) becomes: propose only when `cadence_due(closed, evolve_trades)` **and** `supersede_due(current_brier, self.cfg.supersede_brier)`; the Queen no longer edits its own playbook on cadence alone. `promote()` stays code-owned (unchanged). The existing `self_edit_off_disables_evolution` test is replaced by the calibration-gate tests below.
- Consumes: `src/agent/evolution.rs` `cadence_due`/`propose_playbook_edit`/`promote`; `src/agent/memory.rs` `calibration_summary`/`append_calibration`; `src/config.rs`.

- [ ] **Step 1: Write failing tests** `tests/evolution.rs` (extend) — seed `append_calibration` so the Brier is explicit.
  - `supersede_not_due_when_calibrated` — `brier=0.1`, threshold `0.35` → `supersede_due` false.
  - `supersede_due_when_degraded` — `brier=0.4` → true.
  - `self_edit_off_does_not_freeze` — with `AGENT_SELF_EDIT=false` and a degraded seeded Brier, the proposal path still runs (the gate is calibration, not self-direction).
- [ ] **Step 2: Run** `cargo test --test evolution` → FAIL.
- [ ] **Step 3: Implement** `supersede_due`, the new config key + defaults, the `LoopConfig`/`runtime::init` wiring, and rewire the gate. Remove the now-obsolete `self_edit_off_disables_evolution` assertion.
- [ ] **Step 4: Run** `cargo test --test evolution` → PASS.
- [ ] **Step 5: Commit** `feat(agent): calibration-gated supersedure; self-edit off by default`

---

## Self-Review (run inline — no subagent)

**Spec coverage:** hive mapping → Tasks 1–2 (guard), 3–5 (fan-out/memo), 6–7 (quorum sizing), 8 (supersedure). Underlying contracts unchanged: §8.3 workers (read-only) preserved in Task 3; §8.5 triggers unaffected; §8.6 validation reused by the clamp (Task 7); §8.8 evolution preserved and re-gated in Task 8. No gap.

**Type consistency:** `WorkerMemo.numbers: HashMap<String, f64>` is the single channel-signal carrier in Tasks 3, 4, 6, 7; `EvidenceReport` defined once in Task 6 and consumed by Task 7; `Guard` in Task 1, consumed by Task 2; `WorkerSpec`/`WorkerService` reused from the existing `workers.rs` without redefinition. `Decimal` for all money; `f64`/`i32` only for stance/score/multiplier ratios.

**Precision:** the guard's `stop_breached` and `close_order` exit-side flip are the only places a sign decision touches money direction, and both long/short directions are pinned by Task 1 tests. The close notional is entry-based (`qty.abs() * entry`), so the reduce-only semantics match `position_size` exactly. `size_multiplier` returns `Decimal` and is applied before `physical_validate`, so zero/negative notional never reaches `exec.place`. No `f64` reaches a notional.

**Review Focus:** all five failure modes have their test in the owning task (Task 1 ×2, Task 6, Tasks 6/7, Task 8 respectively).

**Proportion:** interface-level; bodies appear only for the two algorithms the signatures and tests do not determine (`stop_breached`/`close_order` sign logic, `evidence_report`/`size_multiplier` combination rules). The plan is shorter than the code it describes in prose volume, while pinning more decisions.
