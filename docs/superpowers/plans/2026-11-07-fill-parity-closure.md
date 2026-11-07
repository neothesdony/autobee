# Fill-Parity Closure Plan

> **For agentic workers:** REQUIRED SUB-SKILL: use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans` to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. **This plan is not approved until the operator approves it.** Nothing in Task 8 starts without an explicit owner go-ahead.

**Goal:** make paper's fills a faithful prediction of live's, and make the ledger prove itself against the exchange instead of asserting itself. Exit criterion: a daily reconciliation statement that PASSes on paper replay and on a live account, and a paper fill model that charges the slippage live actually pays.

**Evidence:** `docs/ANALYSIS-2026-11-07-fill-parity.md` (this plan answers its §4 findings, in order).
**Prior art:** `docs/superpowers/plans/2026-11-04-paper-live-parity.md` is 0/42 executed. Tasks T3 and T4 below **implement that plan's Tasks 2 and 3 verbatim** (its acceptance tests included) rather than re-specifying them; read those task bodies before starting.

**Architecture:** three additions, in dependency order.
1. A **fill record** (`data/fills/*.jsonl`) that carries `fee` and `client_order_id`, and a `ledger::replay` that reconstructs a book from it. This is the substrate: without it, no invariant can be computed at all.
2. A **paper fill model** that knows the difference between the price the mechanism decided on and the price a real book pays: `SimExecutor` fills at the mark, applies a side-aware slippage term, and (with T3) fires protection on the venue seam.
3. A **reconciliation statement**: one function that re-derives cash and positions from a source of truth and diffs them to the local book, run daily and on demand, writing `data/recon/YYYY-MM-DD.json` and alerting on FAIL. In paper the source of truth is the fill record; live it is the venue's `userTrades` + `income`.

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`; `clippy::all` + `clippy::pedantic` are warnings, and the tree currently has **zero** — keep it at zero (`cargo clippy --all-targets`).
- **Do not change `SIM_FEE_BPS` default (4).** The slippage term is a separate knob (`SIM_SLIPPAGE_BPS`), because fee is a venue fact and slippage is a modelling assumption.
- No SQLite schema change. Durable state goes in `meta` via `Memory::set_meta`/`Memory::meta`, namespaced `recon:` / `paper:` / `live:`.
- Never let the real venue reach the simulated exit path: `protection_fills` must be empty for any executor where `has_venue()` is true (assert this in code, not only in tests).
- A reconciliation FAIL never blocks trading by itself. It **alerts and journals**; refusing new risk stays the job of `venue_ok` and the existing guards. (A recon that can stop trading is a second, unreviewed risk limit.)
- No behaviour change to `reconcile()`'s adoption path. The statement is added *beside* it, not in place of it.
- Conventional commits, one per task: `fix(exec):`, `fix(ledger):`, `fix(agent):`, `feat(recon):`, `test(parity):`.
- **Stage only — do not commit** until the operator asks.
- After each task: `cargo test --test <suite>` green, then full `cargo test` before the next task starts.

## Review Focus

1. **A fill that arrives with no fee** — the archive must still be replayable; a missing fee is `None`, never `0`, and replay must refuse to claim the invariant when any fee is unknown.
2. **Slippage direction** — a buy pays more, a sell receives less. A uniform subtraction is the bug this task exists to prevent, and the test must pin the short side.
3. **A replay across a restart** — the ledger restored from `meta:ledger:paper` must equal `replay(all fills)`; if they differ, the statement says by how much and which symbol.
4. **The venue firing a stop while the engine is thinking** — in live, `protection_fills` must be empty and the reconcile must still be scheduled (no double close).
5. **A paper stop that lands exactly on the mark** — slippage must apply to the exit too, otherwise the fix is cosmetic.
6. **Live commission in a non-USDT asset** — must be reported as an unknown, not as zero, and the recon must show it as a delta rather than hide it.

---

### Task 0: Hygiene — the tree carries two untracked plans and a trace dump

**Files:**
- Delete or commit: `docs/superpowers/plans/2026-11-05-typesafe-integration.md`, `…-revised.md`
- Delete: `par2.json` (a stray `chat.completion` dump in the repo root)

**Steps:**
- [ ] Diff the two typesafe plans; keep the revised one, and ask the operator whether to commit it or drop both (they are not this desk's work).
- [ ] `rm par2.json`.
- [ ] `git status --porcelain` → only this plan and the analysis doc are new.

**Acceptance:** `git status --short` shows no unexplained entries.

---

### Task 1: The fill record carries what the ledger needs to be replayed

**Files:**
- Modify: `src/agent/loop.rs` (both fill-archive sites: Queen `~1542-1553`, guard `~754-767`)
- Modify: `src/agent/memory.rs` (or a new `src/fills.rs`) — an append/read API for recorded fills
- Modify: `src/ledger.rs` — `pub fn replay(fills: &[RecordedFill], start_cash: Decimal) -> Ledger`
- Test: `tests/recon.rs` (new)

**Interfaces:**
- Produces:
```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedFill {
    pub symbol: String, pub side: Side, pub qty: Decimal, pub price: Decimal,
    pub fee: Option<Decimal>,           // None = not recorded; replay must refuse to certify
    pub client_order_id: Option<String>,
    pub origin: String,                 // "queen" | "guard" | "flatten"
    pub ts: String,
}
pub fn replay(fills: &[RecordedFill], start_cash: Decimal) -> Option<Ledger>; // None if any fee is None
```
- `replay` must apply exactly the rules of `Ledger::apply_fill` — call it, do not re-implement (`ledger.rs:154`).

**Steps:**
- [ ] Write the failing test: build 60 synthetic fills (open/add/trim/close/flip), replay, assert the book equals the book built by applying the same fills one at a time.
- [ ] Add `fee` and `client_order_id` and `origin` to both archive sites. `Fee` is `Some(fill.fee)` on both paths — the paper simulator charges a real fee, so there is no reason to omit it.
- [ ] Implement `replay` by folding `apply_fill`.
- [ ] Add a test that a `None` fee makes `replay` return `None`.

**Acceptance:** `cargo test --test recon` green; a new fill line on disk contains `fee`.

**Note:** existing archive rows have no `fee`. Do **not** backfill them by guessing; replay of historical files returns `None` and the statement says "unprovable before 2026-11-07". The old rows are evidence of what was archived, not a fee source.

---

### Task 2: Paper fills at the price the mechanism decided on

**Files:** Modify `src/exec/sim.rs:51-58`; Test `tests/parity.rs`.

Implement **Task 1 of `2026-11-04-paper-live-parity.md` verbatim**, including its `MarkOnlyMarket` test double. Then:

- [ ] Add to `tests/parity.rs` the assertion that `build_executor`'s paper path does not depend on `ticker().last` when a mark exists (the running engine currently hands `SimExecutor` an empty map — `src/exec/mod.rs:28` — so this is the only path paper takes).

**Acceptance:** `cargo test --test parity` green; `grep -n 't.last' src/exec/sim.rs` returns nothing.

---

### Task 3: Paper pays the slippage live pays (the new finding)

**Files:**
- Modify: `src/exec/sim.rs` (`place`, fee/price arithmetic)
- Modify: `src/config.rs` — `sim_slippage_bps: Decimal` from `SIM_SLIPPAGE_BPS`, default `0`
- Modify: `.env.example`
- Test: `tests/parity.rs`

**Interfaces:**
- `SimExecutor::with_slippage_bps(Decimal)`; `place()` fills at `mark × (1 + bps/10_000)` when the order **buys** and `mark × (1 − bps/10_000)` when it **sells**. `reduce_only` is not special-cased: a close that sells still sells.
- Slippage is **not** part of `notional` (that stays the sizing intent); it changes only the fill price, and therefore the fee, which is computed on the slipped price.

**Steps:**
- [ ] Failing test: buy at mark 100 with 5 bps → fill price 100.05; sell at mark 100 → 99.95; fee on the slipped notional.
- [ ] Failing test: a guard-style `reduce_only` short close at mark 100 → 99.95 (slippage applies to exits too).
- [ ] Implement.
- [ ] Wire `build_executor` to pass it (`src/exec/mod.rs:28-34`).
- [ ] Document the knob in `.env.example` with the sentence: *"0 reproduces the pre-2026-11-07 paper PnL; every basis point here is a cost paper was not paying."*

**Acceptance:** `cargo test --test parity` green; with `SIM_SLIPPAGE_BPS=5` the snapshot's `fee_bps` neighbour shows `slippage_bps: 5` in the dashboard snapshot.

**Owner decision required:** the value. Default stays 0 so this task changes no number by itself.

---

### Task 4: Paper's exits fire on the venue seam

**Files:** as specified in **Task 2 of `2026-11-04-paper-live-parity.md`** — implement it verbatim, including `Executor::protection_fills`, the sim's crossed-leg selection (stop wins when both are past), and the shared `apply_exit_fills(fills, origin)`.

- [ ] Add the assertion the prior plan implies but does not state: `BinanceExecutor::protection_fills` returns `Ok(vec![])` and `apply_exit_fills` is a no-op for a venue executor.
- [ ] Apply the same slippage term from Task 3 to a simulated protection fill.

**Acceptance:** the prior plan's four Task-2 tests pass; `cargo test --test guard` green (the guard must not double-close what the venue already closed in paper).

---

### Task 5: Paper books funding at the venue's settlement stamp

**Files:** as specified in **Task 3 of `2026-11-04-paper-live-parity.md`** (settlement at 00:00/08:00/16:00 UTC, persisted marker, credit on a negative rate for both sides).

- [ ] Verify against the live `/fapi/v1/fundingRate` shape already parsed (`parse_funding_income`, `src/exchange/binance/parse.rs`) rather than inventing a second parser.

**Acceptance:** the prior plan's Task-3 tests pass; `meta:paper:funding_last` advances exactly once per settlement across a simulated restart.

**Priority note:** measured cost at current size is ≈0.0027 USDT/trade, ~2.5 % of expectancy (mean hold 4.08 h, 0.01 %/8 h on a 53.25 USDT fill). This task is for correctness, not for the PnL. If the operator wants the shortest path to the exit criterion, T5 can follow T6.

---

### Task 6: Live notices a venue-side exit and verifies what it rested

**Files:** as specified in **Tasks 4 and 5 of `2026-11-04-paper-live-parity.md`**.

- [ ] Additionally assert the reconcile window's *accounting* consequence: between the venue firing and the reconcile, the position must not block a legitimately free slot in the position cap (`loop.rs:1149-1153` path) — either the cap reads the reconciled book or it refuses for the honest reason.

**Acceptance:** the prior plan's Task-4/5 tests pass (`reconcile_pending`, `venue_ok`, `protection_gap`, "no cancel on mismatch"); `cargo test --test live_contract` green.

---

### Task 7: The reconciliation statement (the desk's one result)

**Files:**
- New: `src/recon.rs` (+ `src/lib.rs` export)
- Modify: `src/agent/loop.rs` (daily trigger, alongside the reconcile interval; on-demand via the existing control surface)
- Modify: `src/agent/memory.rs` (`meta:recon:last`)
- Test: `tests/recon.rs`

**Interfaces:**
```rust
pub enum ReconSource { FillRecord, Venue }
pub struct ReconLine { pub symbol: String, pub local_qty: Decimal, pub truth_qty: Decimal,
                       pub local_cash: Decimal, pub truth_cash: Decimal, pub delta: Decimal }
pub struct ReconStatement { pub day: String, pub source: ReconSource, pub ok: bool,
                            pub lines: Vec<ReconLine>, pub unknown_fee_rows: usize }
pub async fn statement(...) -> ReconStatement;   // writes data/recon/<day>.json, journals, alerts on !ok
```

**Steps:**
- [ ] Paper: `truth = ledger::replay(fill record)`, `local = ledger`. Cash line is `local.cash` vs `replay.cash`; symbol lines are quantity diffs for the union of symbols.
- [ ] Live: `truth` = wallet + positions re-derived from `/fapi/v1/userTrades` since `meta:recon:since` plus `/fapi/v1/income` (`FUNDING_FEE`, `COMMISSION`); `local` = ledger. Commission in a non-USDT asset increments `unknown_fee_rows` and is **not** silently zeroed (fix `executor.rs:363-368` so the caller can see it).
- [ ] A statement with `unknown_fee_rows > 0` or `!ok` alerts (`alerts::send`) and journals `kind="recon"`.
- [ ] Run it once per UTC day at 00:05 and after the first successful reconcile of a live boot.
- [ ] Failing tests first: (a) a ledger whose cash was nudged by 0.33 produces `ok=false` and a line naming the delta; (b) a fill record with one `None` fee produces `ok=false` with `unknown_fee_rows=1` and does **not** claim the invariant; (c) a clean book produces `ok=true`.

**Acceptance:** `cargo test --test recon` green; on the real paper book the statement runs and reports the current 0.331 USDT delta as a FAIL — that is the expected first output, and closing it is Task 8's question, not this task's.

---

### Task 8: Close the 0.331 USDT hole and enforce "no thesis, no trade" *(owner-gated)*

**Files:** `src/agent/loop.rs:1427-1499` (ordering), `src/agent/validate.rs:50-85`

- [ ] Make the paper persist atomic: write the trade row **before** the ledger snapshot in the Queen path, matching the guard path (`loop.rs:708` → `742`). Or wrap both in one SQLite transaction — choose one and state why in the commit body.
- [ ] Re-run Task 7 on the live paper book; report the remaining delta before and after. Do **not** "correct" `cash` to match the trades by an adjustment entry: an unexplained delta must be explained, never plugged.
- [ ] **Owner decision:** require `stop_px`, `thesis` and `invalidation` on `Action::Open` in `check_decision`. This changes what the Queen may open, so it lands only with an explicit go-ahead. Failing test first: an open with no stop is refused with `bad_intent`.

**Acceptance:** statement `ok=true` on paper after the ordering fix **or** a written explanation of the residual delta with its cause; the open-without-stop test is either green (owner said yes) or absent (owner said no).

---

## Final verification

- [ ] `cargo test` → 460 + new tests, 0 failed.
- [ ] `cargo clippy --all-targets` → 0 warnings.
- [ ] `build + up -d` the engine; `docker compose logs` shows a first `recon` journal row at the next daily tick.
- [ ] `data/recon/<today>.json` exists, parses, and its `ok` field matches the journal.
- [ ] Re-read `docs/ANALYSIS-2026-11-07-fill-parity.md` §4 and mark each P0/P1 as closed, moved, or re-justified — in the plan's own summary, not in a new document.
- [ ] Parity evidence for the operator: one table with *signal id, expected fill, actual fill, cause* for the last 10 paper fills and — once live exists — the same 10 live fills beside them.

## Sequencing

T0 → T1 → (T2, T3) → T4 → T6 → T7 → T8, with T5 anywhere after T4. T1 is first because every later task's acceptance test needs a fee-bearing fill record; T7 is last-but-one because it is the artifact the operator actually reads.
