# Card coverage: every card read on a flat book — design

**Status:** approved 2026-11-24 (approach A + reviewed list)
**Date:** 2026-11-24
**Supersedes:** nothing

## Intent

On 2026-11-24 the Queen made 62 live decisions and opened nothing. 58 of 62
turns read exactly one card of ten (`coins_inspected=1`); the last turn read
BTCUSDT only, found its 1m cross age 5, and held for the whole board. Two cards
(SOL, BNB) satisfied the 1m/5m trigger at that moment and were never read.

The board is already in the prompt, but the entry trigger is not: the cards
carry the 1h and 15m readings, while the 1m/5m EMA pair lives only behind the
per-coin `indicators` tool. A ten-step budget cannot read ten cards that way, so
the Queen sampled one and generalized. This design puts the trigger on the card
(code arithmetic, no tool step) and makes a hold name every card it decided
against.

## Goals

- Every card carries the 1m and 5m EMA10/30 pair, cross age, and ATR14.
- A flat-book, order-free hold must return `reviewed` naming every card coin.
  A shortfall is refused once and re-asked with the missing coins named.
- The second shortfall is persisted, journaled, and logged; it never loops.
- Orders are never gated. A held book is never gated.
- `AGENT_MAX_STEPS` stays at 10; no new tool, no new dependency.

## Non-goals

- No change to execution refusals, sizing, stops, or the volume gate.
- No change to the all-HOLD fast path: `confirm_hold_board` already reads every
  coin twice.
- No auto-open from a complete `reviewed` list; it is an accounting of reading,
  not a trade signal.
- No prose parsing to infer what was read.
- No schema change to `queen_cycles`.

## Anti-goals

- A coverage gate that refuses an `open`, `add`, `trim`, or `close`.
- Coverage counted from a card merely being in the prompt.
- A retry loop, or a gate that fires on a held book.
- Treating an unreadable coin as a passed reading.

## Constraints

- `AGENT_MAX_STEPS=10` and `AGENT_TICK_SECS=300` in the live `.env`.
- `structure_readings` already fetches 1h and 15m per coin; adding 1m and 5m is
  two more calls per coin, through the existing limiter.
- `ChatToolBrain` does not see the cards; the loop owns them and the review
  gate.
- The active playbook's `selection` tells the Queen to call `indicators` at
  1m/5m (v20). The playbook is subordinate to CORE RULES, so rule 7 can require
  the card reading before the playbook is re-approved.

## Approaches

1. **Hard gate with per-coin tools.** Require `indicators` on all ten. Rejected:
   20 steps against a 10-step budget; needs the budget raised and roughly 5–10×
   the model spend per cycle.
2. **Batch `scan` tool plus a tool-call gate.** One call reads all ten. Workable,
   but the code would still make the Queen fetch arithmetic it can compute, and
   the card would stay incomplete.
3. **Trigger on the card plus a `reviewed` list.** Chosen. The code computes the
   trigger for every card; the decision names every card it read; the gate
   checks the accounting.

## Design

1. **Trigger arithmetic** (`src/agent/tools.rs`): extract `trigger_from(candles,
   tf, now_ms) -> Option<Trigger>` from the logic `indicator_payload` already
   uses. `Trigger { up: bool, cross_age: Option<usize>, atr_pct: Option<f64> }`.
   Completed bars only, same clock as the card; `None` when the series is too
   short.
2. **Structure pass** (`src/agent/loop.rs`, `structure_readings`): for every
   coin, fetch 1m and 5m (120 bars each, joined), and push a reading named
   `trigger` with `pair_1m` (1/0), `cross_age_1m`, `atr_1m_pct`, `pair_5m`,
   `cross_age_5m`, `atr_5m_pct`. The reading is pushed **before** the 1h
   dead-window and lower-low continues, so every card gets one. A failed fetch
   pushes the reading with the failed side's keys absent and a findings string;
   absence renders `?`, never zero.
3. **Card** (`src/agent/recommend.rs`): `Readings` gains the six fields;
   `build_card` reads them from the `trigger` reading; `compact_line` prints
   `| 1m up age 2 atr 0.11% | 5m up age 7 atr 0.31%`, with `?` for unknown.
4. **Decision accounting** (`src/agent/types.rs`): `QueenDecision` gains
   `#[serde(default)] pub reviewed: Vec<String>`. `schema_validate_with_drops`
   and `rebuild_decision_json` preserve it; the prompt schema names it.
5. **Gate** (`src/agent/loop.rs`, inside the decide block and before
   `record_decision`, so a refused hold is never persisted): when the book is
   flat, every action is `hold` (or the array is empty), and a card coin is
   missing from `reviewed`, call `decide_with_nudge` once. The nudge names the
   missing coins. A second shortfall journals `coverage-gap` and proceeds.
   The re-ask is a fresh turn (`run_with_system` clears the session); the cycle
   log records the second turn's `reviewed` and its gap.
6. **Prompt** (`src/agent/runtime.rs`): the SCHEMA block gains
   `"reviewed":["BTCUSDT", ...]`; rule 7 says the trigger is on the card and a
   hold must name every card, with one refusal if it does not.

**My calls.** Gate only a flat book: a held position's job is protection and it
already reaches the deep loop. Gate only hold-only/empty decisions; any action
that changes the book is not gated. One retry, as a fresh turn. `reviewed` is
checked as a subset (every card coin present; extras ignored). A failed fetch
still counts as read: the turn tried.

## Consequences

Per cycle: two extra klines per coin (~20 calls, ~2s), roughly 45 more characters
per card, and up to one extra model turn on a flat-book shortfall. Until the
model learns the field, every flat hold can cost two turns; the daily cap still
binds each turn. The gate cannot create a trade. The next binding constraint
remains the 1.5× volume gate on reclaim/breakdown, deliberately untouched.

## What is left to the builder

- Whether `decide_with_nudge` shares `decide_with`'s system builder or appends
  the nudge in `run_with_system`.
- The exact journal text/tag (`coverage-gap`) and whether the dashboard surfaces
  it beyond `recent_activity`.
- Whether `trigger_from` lives in `tools.rs` or `market/indicators.rs`; keep it
  `pub(crate)` and pure either way.
- The companion playbook v21 `selection` line that reads the trigger from the
  card instead of calling `indicators` (owner approval, not code).
