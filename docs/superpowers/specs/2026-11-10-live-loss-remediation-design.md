# Live Loss Remediation — Design

**Status:** approved for planning
**Date:** 2026-11-10
**Trigger:** the live demo account lost 2.08% (2848.64 → 2789.47) over 13 hours, 8 positions executed, 0 of them long, and the database recorded only 4 of the ~7 closed trades.

## Intent

The live book is losing for two separate reasons, and only one of them is
about trading:

1. **The record is wrong.** A close that filled at the venue but whose
   response could not be read was never booked. `reconcile` then replaced the
   whole book — cash included — from the venue wallet (`loop.rs:506`,
   `Ledger::from_account`, `types.rs:118`). The loss moved the account and
   left no `queen_trades` row, no calibration sample, no attribution. The DB
   says 4 trades and −24.07; the account lost −59.17. Calibration, edge
   attribution, the evolution cadence, and the Queen's own sizing all read
   that false record.

2. **The entry rule cannot see a chase.** `evidence_report` votes a short when
   `trend < 0 || setup < 0` (`sizing.rs:158-168`), so a 1h downtrend at the
   bottom of its range counts as a channel even when `setup = +1` says
   "washed out, good long entry". `flow` was a persistent −1 (ETF outflows,
   Extreme Fear). "1h below EMA20 + bearish headlines" therefore cleared the
   two-channel quorum all day, and all 8 executed positions were shorts with
   1h `range_position` between 0.088 and 0.130, inside a market that rallied
   +2.1%.

Fixing (2) without (1) leaves the next experiment with no trustworthy
scoreboard. Fixing (1) without (2) produces an honest record of the same
bleeding.

There is a third gap the operator named: live starts from nothing. Paper has
27 calibration samples, 29 trades and two written lessons that live cannot
see, so the live Queen relearns its own honesty from zero while it already
has a 41%-at-0.57 record available. A permanent, weighted paper prior (D7)
and paper's written lessons (D8) close that gap without importing paper's
positions or its fills. All three are in scope; the exit policy is not.

## Evidence base

| Fact | Value | Source |
|---|---|---|
| Live equity | 2848.64 (11-09 11:30Z) → 2789.47 (11-10 00:32Z) | `data/equity/20261109.jsonl`, `20261110.jsonl` |
| Executed positions | 8, all short | `decisions.actions`, `data/fills/*.jsonl` |
| Entry 1h range position | 0.088, 0.122, 0.130, 0.119 | `decisions` 1098, 1109, 1117, 1124 |
| Closed trades in DB | 4, −24.07 | `queen_trades` mode=live |
| Closed trades at the venue | ≥7, ≈−57 | equity deltas 12:15–12:33, 14:46–14:55, 22:01, 22:46, 00:16 |
| Unrecorded single trade | −24.4, XRP entered 12:08 | `decisions` 1067 states −$23.44 unrealised; no `queen_trades` row |
| Calibration | 0/3, Brier 0.304 | `queen_calibration` mode=live |
| Exits | 0 stops, 0 targets, 4 discretionary at 0.10–0.81R | `decisions` 1107, 1111, 1122, 1124 |
| Fills vs decisions | exact to the tick, sizes exact | `data/fills/*.jsonl` vs `decisions` |
| Paper record | 29 trades, 12 wins, +7.59; Brier 0.272 on 27 samples at stated 0.568 | `queen_trades`, `queen_calibration` mode=paper |
| Paper trend bucket | 19 trades, 8 wins, +9.23 | `queen_trades` mode=paper |
| Paper lessons | 2, invisible to live | `queen_journal` kind=lesson, mode=paper |

The `order filled at no price` bug that caused the unbooked entries is fixed
by `d02e164` and is in the running image. The record hole it exposed is not
fixed, because any unreadable fill response takes the same path.

## Decisions

**D1 — A close that filled is a fill.** `Executor` gains
`last_fill(&self, symbol) -> Result<Option<VenueFill>, ExchangeError>`, read
from a small window of `/fapi/v1/userTrades` and reduced to the row with the
newest `time` — the endpoint's row order is not documented, so `limit=1`
could return the oldest trade on the symbol. When a reduce-only placement
returns an error, the loop asks the venue whether the position is still there
before it believes the order failed. A `-2022 ReduceOnly Order is rejected`
after a filled close is the common shape of this failure.

**D2 — Reconcile never silently absorbs PnL.** Before adopting the venue
book, every local position the venue no longer holds is booked from
`last_fill`. When no fill is readable, the cash delta is journalled as
`unbooked_pnl` and alerted instead of disappearing. The invariant is: a
difference between local cash and venue cash is either a booked trade or an
alert, never a silent write. `book_exit` syncs protection with the post-fill
book, so a flat position passes quantity zero: `sync_protection` cancels the
orphaned legs and places nothing (`executor.rs:779`), which is also what the
guard needs to clear the stop it just orphaned. A reconcile therefore places
no market order.

**D3 — One booking path.** `QueenLoop::book_exit(&Fill, origin)` owns: mark
update, `apply_fill`, the trade row (a full close advances the cadence, a trim
records a partial), calibration when a thesis with a stated confidence exists,
the calibration/thesis archive rows, `close_thesis` when the position is flat,
and `sync_venue_protection`. The guard, the reduce-only recovery, and the
reconcile backfill all call it. The decision-close path keeps its own scoring
(`exit_score`, trim handling) because its edge class and confidence come from
the intent, not the thesis.

**D4 — A range chase is a code veto.** New shorts are refused when the 1h
`range_position` is at or below `AGENT_RANGE_CHASE_LOW` (default 0.20); new
longs at or above `AGENT_RANGE_CHASE_HIGH` (default 0.80). The reading comes
from the price-structure worker's `metrics` as `range_pos_1h`, so it is one
deterministic key rather than whichever indicators call ran last. A memo with
no `range_pos_1h` does not veto: missing evidence is not a chase.

**D5 — A protection gap is visible.** An adopted position with no stop and no
local stop intent journals `protection_gap` and alerts. It is not invented,
and it is not silent. The alert text is sorted by symbol so `alerts::send`'s
ten-minute dedupe actually suppresses the repeat, and the gap does **not**
set `reconcile_due`: the periodic reconcile and the convergence pass already
retry, and a due flag would re-run the check on every guard tick for as long
as the gap exists.

**D6 — The risk cap follows the record.** When the calibration record is
degraded — `supersede_due(brier, threshold, samples, min_samples)` or a closed
record of 0 for 3 or more — the per-trade risk cap is halved. The Queen may
choose size below the cap; it may not choose above it.

**D7 — Paper keeps a permanent minority vote on calibration.** Live never
starts from zero and never stops hearing paper. `Memory` gains a
`paper_weight` (default 0.0, set to `AGENT_PAPER_WEIGHT` = 0.3 in live), and
`pooled_calibration()` blends the two records as a weighted sample:

```
n_eff   = n_live + w · n_paper
brier_eff = (n_live · b_live + w · n_paper · b_paper) / n_eff
hits_eff  = hits_live + w · hits_paper
```

With the current numbers (live 3 samples / 0.304, paper 27 / 0.272, w = 0.3)
that is 11.1 effective samples at Brier 0.281 and 3.3 effective hits. Three
consumers read it: the calibration line in `context_pack`, the degrade trigger
in `effective_risk_cap`, and the Brier/sample inputs to `evolution_due`. The
evolution **cadence** stays live-only: paper trades must not trigger a live
playbook rewrite. `w = 0` reproduces today's behaviour exactly.

**D8 — Paper's written lessons are readable in live.** Lessons are rules, not
statistics and not positions, so a live decision may read the live and paper
`lesson` journal rows. They are rendered in their own labelled block; no
thesis, trade, journal entry, or ledger row crosses.

## What transfers, and what does not

| Paper data | Live can use it | Why |
|---|---|---|
| Calibration (Brier, hits, samples) | yes, weighted (D7) | thesis-level outcome; fills do not enter it |
| Written lessons | yes, labelled (D8) | rules, not positions |
| Playbook | already does | one global table, shadow-gated |
| Trade PnL, edge attribution | **no** | paper fills at the mark with no queue and no real funding |
| Open theses, ledger, positions | **no** | they describe a book live does not hold |
| Evolution cadence (`closed`) | **no** | a live rewrite must be earned by live trades |

Paper's trend bucket is the trap the table describes: +9.23 across 19 trades,
the same trade live kept losing on. Copying that record would tell the Queen
that trend shorts work and license more of them. A weighted *calibration*
prior does not — it only says how honest the 0.55–0.6 confidence is — and the
range veto (D4) still refuses the entry.

## Non-goals

- **Exit policy.** Whether the discretionary 15m "structure flip" should
  become a venue trailing stop is a design decision, not a bug fix. It gets
  its own spec. This plan only makes every exit book correctly, whichever
  mechanism fires.
- **Correlation cap.** "One correlated long at a time" is playbook prose. A
  code cap needs a definition of correlated beta and a book-level view in
  `physical_validate`; separate spec.
- **Fee attribution.** `queen_trades.pnl` carries the exit fee only; the entry
  fee is in `cash`. Fixing it needs a stored entry fee per position and a
  schema change. Deferred.
- **Trade-level transfer.** Paper's trade PnL, edge attribution, theses, and
  ledger never enter a live decision. Only the calibration statistic (D7) and
  the written lessons (D8) cross, because only those survive the difference
  between a simulated venue and a real one.
- **Repairing the live record.** Backfilling from `/fapi/v1/income` or
  resetting the live-mode rows is an operator decision, documented at the end
  of the plan, not automated here.
- Dashboard changes. The new veto and journal kinds ride existing cards.

## Constraints

- Rust edition 2024, `rust-version = "1.85"`, `clippy::all` +
  `clippy::pedantic` at warn, `unsafe_code = warn`.
- No SQLite schema change. Anything durable goes in `meta` under a namespaced
  key; the existing `add_column_if_missing` path stays the only migration
  tool.
- Paper history is not rewritten, and mode scoping is preserved: every new
  read binds `self.mode`, except the two cross-mode reads D7 and D8 name,
  which read `paper` beside the calling mode and never write.
- No new live gate, no change to `build_executor`, no order placed from a
  reconcile or a backfill.
- The live record must never be repaired by inventing a price: a booked exit
  uses a venue-reported fill price or the position's entry, and nothing else.

## Review focus

1. A `last_fill` older than the close intent — booking it would double-count
   an exit the engine already applied.
2. A `Trim` whose remaining quantity is not zero — the recovery path must not
   book it as a full close or advance the evolution cadence.
3. Two positions closing between reconciles — the aggregate cash delta must
   not be attributed to one symbol when per-symbol income is unavailable.
4. A worker that failed to report `range_pos_1h` — absence must not veto a
   trade the Queen is otherwise entitled to take.
5. A position closed by the guard between the account read and the adoption —
   the guard has already booked it, so reconcile must not book it again.
6. A live handle with `paper_weight = 0.0` — every number must equal today's,
   so the feature is off by a single config value.
7. A paper handle reading calibration — it must not blend itself twice or see
   live rows, and a weight above 1.0 or below 0.0 must be clamped, not
   trusted.

## Files this touches

- `src/exchange/types.rs` — `VenueFill`, `Executor::last_fill`
- `src/exchange/binance/parse.rs` — `parse_user_trade`
- `src/exchange/binance/executor.rs` — `last_fill`
- `src/agent/loop.rs` — `book_exit`, reduce-only recovery, reconcile backfill,
  protection gap, range veto, effective risk cap, pooled calibration inputs
- `src/agent/sizing.rs` — `chase_into_range`
- `src/agent/channels.rs` — price-structure metric contract (`range_pos_1h`)
- `src/agent/workers.rs` — `PROMPT_KEYS`
- `src/agent/memory.rs` — `calibration_hits`, `paper_weight`,
  `pooled_calibration`, `recent_lessons_any_mode`, `context_pack`
- `src/config.rs`, `src/main.rs`, `src/agent/runtime.rs` — the range thresholds
  and `AGENT_PAPER_WEIGHT`
- `tests/live_executor.rs`, `tests/loop.rs`, `tests/gate.rs`,
  `src/agent/sizing.rs`, `src/agent/memory.rs` unit tests
