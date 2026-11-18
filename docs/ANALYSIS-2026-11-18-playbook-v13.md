# Playbook v13 analysis and contract-hardening decisions

**Date:** 2026-11-18
**Scope:** the active Queen playbook (`docs/playbook/v13.md`), the gate code at
`f794c67`, and the live record in `data/autobees.sqlite` since v13 activation.
**Status:** findings and decisions. The implementation plan is
`docs/superpowers/plans/2026-11-18-playbook-contract-hardening.md`.

## Snapshot

| Property | Value |
|---|---|
| Active version | v13 (2026-11-17 08:07 UTC) |
| Body hash | `59b868ba8a9081f9c0a3263f864dfc641f5e2fb1b8276d4ebbec9a03a68b5529` |
| Drift | DB body and `docs/playbook/v13.md` are byte-identical |
| Prose | 399 / 400 words; all five required sections present |
| Gate block | `volume_bars: 20`, `volume_ratio: 1.5`, `require_range_reading: true` |
| Live since activation | 179 cycles, 7 act cycles, 0 trades |
| Every post-v13 attempt | 7 of 7 refused with `range reading missing` |

v13 repaired the false 1%-risk-cap premise and added two real protections
(the filtered universe and the oversold short gate). The remaining defects are
in the contract's description of the gate, the reviewer that is supposed to
catch such drift, and one unenforced portfolio rule.

## Enforcement matrix

| Claim | Enforcement |
|---|---|
| Five sections, word cap, forbidden contradictions | `playbook.rs:32-80` |
| Gate parameters | `levels.rs:168-233`; consumed by `loop.rs`, `tools.rs`, `execute.rs` |
| Two-channel quorum | `sizing.rs:84-105, 208-300, 370-391` |
| 1h lower-low veto on longs | `execute.rs:305-315` |
| Short floor and confirmed breakdown | `sizing.rs:406-427`; `levels.rs:133-146` |
| `require_range_reading` | `execute.rs:421-435` |
| Stop required, correct side, cost ratio | `validate.rs:306-335` |
| Leverage <= 20x, margin fit, one position per coin | `validate.rs:291`; book rules |
| No stop widening | `protection.rs:45-102` |
| Filtered top-10 universe | `runtime.rs:371-409` |
| **Risk not capped as % of equity** | none; `validate.rs:309` (v13 states this correctly) |
| **One correlated position** | none |
| **Never average** | none |
| **Calibration-scaled sizing** | none |

## Findings

**F1 (high) — the selection prose misdescribes the quorum.** v13 says "price
structure plus one of positioning/flow/news". The code's channels are `flow`,
`structure-15m`, and `price-structure`; positioning never votes
(`sizing.rs:84-105`; CORE RULE 3 in `runtime.rs:291-294`). The prose names a
non-voting channel and omits a voting one.

**F2 (high, deferred) — the structural prose is stricter than the gate.** v13
requires a printed lower high or higher low plus a reclaim. The gate can vote
`price-structure` on a worker-supplied `setup` label (`sizing.rs:96-102,
258-293`; `workers.rs:47`). The prose is mechanical; the enforcement is a model
label. This needs a separate design decision and is a non-goal here.

**F3 (medium) — calibration numbers in the body are stale.** v13 says "live
2/9 at 0.53; pooled Brier 0.273". The current record is 3/12, Brier 0.270,
pooled 0.271 (`data/metrics/daily-20261118.json`; gate audit §2.3). The memory
pack already injects a live CALIBRATION block every cycle (`memory.rs:1421+`);
duplicating a moving statistic guarantees drift.

**F4 (medium) — the range gate and the Queen's reading disagree.** Every
post-v13 attempt was refused with `range reading missing` while the rationale
cited a `range_pos_1h` value. The gate reads the `structure-1h` memo
(`sizing.rs:476-508`); the `market` tool exposes `stats.range_pos` for 1h bars
(`tools.rs:557-563`). Two sources can disagree when the execution-time memo
set is stale or the 1h fetch fails. The gate also still accepts a
`range_pos_1h` from any memo (`missing_range_veto` uses `range_reading`), which
is a fail-open hole in the opposite direction.

**F5 (medium) — 399/400 words leaves no edit budget.** The v11 -> v12 recovery
had to trim prose because the body was 408 words. One word of headroom makes
the next semantic edit a choice between trimming risk text and failing
validation.

**F6 (medium) — "one correlated long at a time" is prose.** There is no
correlation code. BTC/ETH/SOL correlate 0.76-0.93; three same-direction
quorums are one factor bet.

**F7 (low) — flow sign is narrated wrong.** Two of the seven attempts cite
"negative news" as confirming a long. `news_sentiment` is -1 bearish
(`channels.rs:55`); the flow channel votes on its sign.

**F8 (governance) — the reviewer still teaches the old rule and ignores tape
fit.** `REVIEW_SYSTEM` says "Channel quorum: price structure, positioning,
news flow" (`playbook_review.rs:453-456`), repeating F1. The model's
`fits_tape` flag is parsed and stored on `AnalyzedReview` but never reaches
`combine_verdict`; a model can return `approve` with `fits_tape:false` and the
proposal is approved. There is no check of sentences that claim code
behaviour.

## Decisions

- **D1 — one source for the range gate.** The gate reads
  `range_pos_1h` only from the code's `structure-1h` memo. If a named coin has
  no usable 1h memo (only a 15m memo, or a 1h memo without a range and without
  an unreadable flag), execution fetches the 1h structure before judging. A
  missing or unreadable reading still fails closed.
- **D2 — the reviewer is bound to the code contract.** The review prompt
  carries an authoritative CODE CONTRACT (risk, leverage, quorum, short floor,
  range gate, universe, correlation). The model must return
  `code_claims_match`; a false value rejects. `fits_tape:false` also rejects.
  The diff lists every candidate sentence that mentions "code" so the review
  can focus on claims.
- **D3 — the body cap becomes 500 words.** 500 keeps the playbook a summary
  (about 700 tokens, inside the 4,000-token pack) while restoring edit
  headroom.
- **D4 — one correlated position per direction.** For a new `open`, the engine
  fetches 30 completed daily bars for the candidate and each same-direction
  position, computes daily returns, and refuses when |Pearson rho| >= 0.7.
  Unreadable or insufficient data refuses the open (fail closed). The switch
  is `AGENT_CORRELATION_CAP`, default true; `LoopConfig::default` leaves it
  off for tests. This is not a percentage risk cap and does not aggregate
  positions into one risk unit.
- **D5 — v14 is a text alignment, not a strategy change.** Replace the
  selection quorum sentence, add the universe filter, replace the hardcoded
  calibration numbers with a CALIBRATION-block instruction, and state the
  correlation rule the code now enforces. Activation is owner-gated through
  the `playbook` CLI; versions stay immutable.

## Non-goals

- Enforcing the mechanical structure prose (F2) or replacing the worker
  `setup` label with a code reading.
- A percentage risk cap, calibration-scaled sizing, ATR stop floors, or a
  regime stand-down. Those remain separate owner decisions.
- "Count correlated positions as one risk unit": there is no percentage risk
  cap to aggregate.
- Changing the quorum count, the short floor, the range flag, or the universe
  floor in this tranche.
- Direct SQLite edits. Every playbook write goes through `src/bin/playbook.rs`.

## Acceptance criteria

1. A `price-structure` memo carrying `range_pos_1h` cannot satisfy the range
   gate; only `structure-1h` can.
2. A named coin with only a 15m memo gets a 1h refresh before the range gate.
3. A reviewer that returns `code_claims_match:false` or `fits_tape:false`
   produces a rejected review even when its verdict is `approve`.
4. `REVIEW_SYSTEM` no longer names positioning as a voting channel.
5. The playbook validator accepts a 500-word body and rejects 501.
6. A second same-direction position with |rho| >= 0.7 is refused; an
   uncorrelated second position is allowed; an unreadable 1d feed refuses.
7. v14 is active, drift-clean, and its quorum, calibration, universe and
   correlation sentences match the code.
8. The full targeted test set passes with `cargo test --jobs 2`.
