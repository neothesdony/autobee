# Shadow Book Rules Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the shadow A/B window book by the rules the live engine actually books by, so a candidate is promoted on a faithful comparison, and put every "what would this action do to the book" rule in one module (`agent::book`) with two callers.

**Architecture:** Two commits on one branch. Commit 1 extracts `agent::book` from `agent::booking` and `agent::loop::{to_order, floor_to, client_order_id}` and moves the cycle onto it with no behaviour change. Commit 2 moves the replay onto it: seeded books, stop scan at decision marks, trim sized at the mark, one paper fill model shared with `SimExecutor`, every booked fill counted as a trade, the exit floor as book mechanics, and a fidelity stamp that restarts a stale window instead of evaluating it.

**Tech Stack:** Rust 2024, `rust_decimal`, `serde`, `rusqlite`, `tokio`, `async_trait`.

**Spec:** this plan's Design section below (agreed with the owner on 2026-11-14; recorded in ADR-0006).

## Global Constraints

- `edition = "2024"`, `rust-version = "1.85"`, `clippy::all` + `clippy::pedantic` at warn.
- `promote()`, `build_promo_metrics()`'s thresholds and the 25% drawdown tolerance are untouched.
- The replay never re-runs admission (quorum, min notional, leverage ceiling, position cap, opposing side). A recorded intent already passed those.
- The replay models the engine that would run: stop only, no take-profit reflex.
- No behaviour change in commit 1. Same tests, same numbers.
- A stale-fidelity window is refused and cleared, never evaluated with defaults.
- `GLOSSARY.md` gains **Book step**; ADR-0006 records the decision.

## Design (settled)

- Book mechanics — stop closure, sizing at the mark, lot step, fee/slippage, exit side, leverage, the exit floor — live in `agent::book` and are used by both the cycle and the replay.
- Stops are sampled at decision marks, before that decision's intents are applied. Fill at the observed mark through the guard's close order, so the replay's stop path is the guard's path.
- Both replay books are seeded from the live ledger at window start.
- `trades` counts every booked fill.
- The floor's parameter is renamed to what it is (`held_hours`); its value and the config name are unchanged.
- Seeded positions were adopted at window start: their entry time is the window start (`entry_at`), and a held position with no recorded entry time is treated as aged by the intent timestamps.

---

### Task 1: `agent::book` — extraction, no behaviour change

**Files:**
- Create `src/agent/book.rs`
- Delete `src/agent/booking.rs`
- `src/agent/mod.rs` — `pub mod book;` replaces `pub mod booking;`
- `src/agent/execute.rs` — imports, `book_applied` → `record_exit`
- `src/agent/loop.rs` — remove the moved functions, `book_exit` → `apply_exit`, move its `to_order` test
- `tests/loop.rs` — `book_exit` → `apply_exit`

**Interfaces:**
- Produces: `book::{client_order_id, floor_to, to_order, paper_fill}`, `QueenLoop::{apply_exit, record_exit}`.

Steps:

- [x] Write `src/agent/book.rs` with `paper_fill` and its unit test first (RED because it does not exist), then the moved items: `client_order_id`, `floor_to`, `to_order`, `apply_exit` (was `book_exit`), `record_exit` (was `book_applied`), `thesis_edge`.
- [x] `paper_fill(side, qty, mark, lot, fee_bps, slip_bps) -> Result<Fill, String>` must reproduce `SimExecutor::place`'s arithmetic exactly: price = mark ± slippage, quantity floored to `lot`, fee = notional × bps, and the same two refusals (non-positive price, quantity below the step).
- [x] Make `SimExecutor::place` delegate to `book::paper_fill`; delete the duplicated arithmetic.
- [x] Update callers and move `loop.rs`'s `TestVenue` + `an_order_that_rounds_to_zero_is_refused` into `book.rs` tests.
- [x] Expected: `cargo test --all-targets` → same pass count as baseline, 0 failed; `cargo clippy --all-targets` → no new warnings.
- [x] Commit: `refactor(book): one module owns the intent-to-book rules`.

### Task 2: The replay books by the rules

**Files:**
- `src/agent/book.rs` — `apply_intent`, `apply_stop`, `Applied`
- `src/agent/evolution.rs` — replay runs on `book`, stops, trims at the mark, `trades` counts fills
- `tests/evolution.rs` — four new cases

**Interfaces:**
- Consumes: Task 1's `book::paper_fill`, `book::to_order`.
- Produces: `book::apply_intent(book, intent, obs, rules) -> Result<Applied, Veto>`, `book::apply_stop(book, marks, rules) -> Vec<Applied>`.

Steps:

- [x] RED: `tests/evolution.rs` — a stop is honoured (`open` at 100 with stop 90, a later mark of 89 books a close at 89, PnL negative, position flat).
- [x] RED: a trim is sized at the mark, not the entry (open at 100, mark 50, trim 500 → 10 units, not 5).
- [x] RED: `trades` counts a stop close as well as intent fills.
- [x] RED: a stop that is never breached books nothing.
- [x] GREEN: implement `apply_intent` / `apply_stop` over `to_order` + `paper_fill` + `ledger.apply_fill`; `shadow_run_with_fees` keeps its signature and calls them.
- [x] Expected: `cargo test --all-targets` green; the five existing `shadow_run` cases still pass unchanged.
- [x] Commit: `fix(eval): the shadow replay obeys the stop and the mark`.

### Task 3: Seed, stamp, and refuse a stale window

**Files:**
- `src/agent/evolution.rs` — `ShadowWindow::{start, start_at, fidelity, at, slip_bps, lot_sizes}`, all `#[serde(default)]`; `FIDELITY: u8`
- `src/agent/loop.rs` — `maybe_evolve` seeds the window and refuses a stale one
- `src/agent/memory.rs` — unchanged read; the refusal is the caller's
- `tests/memory.rs`, `tests/evolution.rs`

**Interfaces:**
- Produces: `ShadowWindow::new(...).seeded_with(ledger, at)`, `ShadowWindow::is_current_fidelity()`, `ShadowWindow::evaluate` seeding both books.

Steps:

- [x] RED: a window seeded with a live position books that position's close (today it is skipped), and both books start from the same book.
- [x] RED: a window whose fidelity is missing or older evaluates to nothing and `maybe_evolve` clears it with a `shadow restart` journal row.
- [x] RED: a window round-trips through the meta row with the new fields, and one written before them still loads (`#[serde(default)]`).
- [x] GREEN: implement; `maybe_evolve` seeds from `self.ledger` + `marks` and stamps `FIDELITY`.
- [x] Expected: `cargo test --all-targets` green.
- [x] Commit: `feat(eval): seed the shadow window and version its rules`.

### Task 4: The exit floor becomes book mechanics

**Files:**
- `src/agent/book.rs` — `apply_intent` applies the floor via `sizing::would_veto_close`, parameter renamed `held_hours`
- `src/agent/execute.rs` — the floor block at ~447 is replaced by the module's veto
- `src/agent/sizing.rs` — `would_veto_close` parameter `bars_held` → `held_hours` (value untouched)
- `tests/sizing.rs`, `tests/evolution.rs`

**Interfaces:**
- Produces: `book::Veto::ProfitFloor`.

Steps:

- [x] RED: a positioned coin with no open thesis is still held to the floor (today the `if let Some(thesis)` skips it).
- [x] RED: the replay vetoes the same close the live path vetoes.
- [x] GREEN: move the call; pass `held_hours` from the thesis live and from the intent timestamps in the replay.
- [x] Expected: `cargo test --all-targets` green; `cargo clippy --all-targets` clean.
- [x] Commit: `fix(exit): the profit floor is book mechanics, not a thesis branch`.

## Review Focus

1. A stop on a seeded position firing in both books identically — it must not tilt the A/B.
2. A window recorded after the upgrade but evaluated with `at` empty — held hours must not become a veto.
3. `paper_fill` parity — `SimExecutor` must produce byte-identical fills after the move.
4. A replay `close` for a coin the seeded book holds — it must book, not skip.
5. `trades == 0` — the candidate-never-traded precondition must still hold.
