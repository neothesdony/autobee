# Entry Gate Alignment and Mark-Price Parity — Design

**Date:** 2026-11-12
**Status:** Proposed for approval
**Scope owner:** the operator.

## Intent

The live book has been flat for 17.5 hours. The deep check found a layered
cause, not a single bug:

- The approved v9 playbook's long entry is a **15m** higher low with expanding
  volume and a reclaim above the 15m EMA20. The code's price-structure worker
  only evaluates the **1h** trend/setup. A valid 15m setup therefore cannot
  earn a second quorum vote.
- The Queen often claims a two-channel quorum that the code's `EVIDENCE` row
  does not contain. In several cases her own evidence text admits the code's
  count. The code's veto is correct; the model is rationalizing around it.
- The Queen can name any of the top 20 coins, but the engine refreshes price
  marks only for the 10-coin boot watchlist. AVAX was visible and had valid
  two-channel evidence, but `risk.mark = 0` turned the open into
  `BadIntent`.
- The prompt and playbook say the risk cap is **1% of equity**. The code
  silently halves it to **0.5%** while live calibration is degraded (5 live
  samples, 1 hit). All six AVAX proposals risked 0.62–0.94%: valid under 1%,
  invalid under 0.5%.
- The venue's protective orders trigger on `MARK_PRICE`, but the local ticker
  reads `/fapi/v1/ticker/24hr`, which does not carry a mark. The guard
  therefore judges stops on the last price, and the main loop overwrites the
  guard's mark with the last candle close.

This change makes the gate implement the playbook's long rule, makes the
evidence row complete and authoritative, removes the hidden risk-cap
halving, covers every coin the Queen can name, and puts the local guard and
the venue stop on the same price.

## Goals

1. The gate mechanically implements the v9 long confirmation: a rising
   15m low sequence, expanding volume, and a completed 15m close above the
   15m EMA20.
2. The `EVIDENCE` row includes the 15m vote, so a valid 15m setup can count
   as price structure alongside flow.
3. The prompt states, and the plan verifies, that a `TooWeak` evidence row
   means `actions: []`; the model must not claim a different channel count.
4. The code always enforces the approved 1% risk cap. The hidden 0.5%
   halving is removed.
5. Any coin the Queen can name can be priced: an open/add fetches its mark
   on demand if the watchlist sweep has not produced one.
6. The local guard and the venue's resting stops use the same mark price.
   A held coin's mark is written by one authority and is not overwritten by
   the watchlist sweep.
7. The active playbook carries its `---` parameter block; the gate reads
   the approved numbers rather than compiled defaults.
8. A `risk_too_high` veto names the risk and the cap, so the Queen can size
   the next attempt correctly.

## Non-goals

- Changing the v9 short-floor rule (0.25 / completed 1h breakdown / 1.5x
  volume). The deep check verified it against live klines; it stays.
- Adding a correlation/exposure cap or changing the position cap.
- Changing the Queen's model/provider, the perception gate, or the watchlist
  rotation.
- A strategy profitability study or a full backtest of the 15m rule. The
  plan adds a replay-style unit test, not an alpha study.
- The two-wallet/account issue found on 11-11. That is a separate operational
  check.
- Enabling live trading; the engine is already live under the existing
  owner acknowledgement.

## Constraints

- Rust 2024 edition, `rust-version = "1.85"`.
- No new dependencies. Use `rust_decimal`, `rusqlite`, `serde`, `tokio`,
  `async-trait`.
- `data/` and `.env` are gitignored. Tests are local and gitignored
  (`/tests/`). Commit only `src/` and `docs/`; do not `git add tests/`.
- The approved v9 playbook is the authority. This change implements it; it
  does not replace the strategy.
- The mark price must come from `/fapi/v1/premiumIndex`; the live
  `/fapi/v1/ticker/24hr` response has no `markPrice` or `indexPrice`.
- The venue's protective orders use `workingType=MARK_PRICE` and
  `closePosition=true`. The local guard must use the same price.
- The gate fails closed: a missing 15m history, a failed candle fetch, or a
  missing mark refuses new risk rather than guessing.

## Approaches considered

**A. Prompt-only.** Tell the Queen to stop claiming a quorum the evidence
row does not show. Rejected: the code still cannot see the 15m setup, so the
model will keep rationalizing, and the missing mark/cap bugs remain.

**B. Gate-first alignment (chosen).** Implement the 15m confirmation in code,
feed it into the evidence row, add a prompt consistency rule, remove the
hidden cap, fetch marks on demand, and fix the mark-price/guard parity. This
is the only approach that makes the code and the approved playbook agree.

**C. Change the playbook to 1h.** Keep the 1h gate and rewrite the playbook
to trade 1h structure. Rejected by the owner: it abandons the 15m entry style
and the faster reversal handling the playbook was written for.

**D. Remove the quorum/range filters.** Rejected: contradicts the v9
approval and the live risk record. The short-floor veto is correct.

## Decisions

### 15m long confirmation

Add a deterministic structure reading to the gate, not another free-form
worker label. In `levels.rs` (or a small `structure.rs` if the builder
prefers):

- Fetch at most 50 completed 15m candles for an open long.
- Require a trailing run of at least two strictly rising completed-bar lows.
- Require the last completed 15m close to be above the 15m EMA20.
- Require the last completed bar's volume to be at least 1.5x the mean of the
  ten bars before it.
- Return `None`/false on a short history, a failed fetch, or a non-finite
  reading. The gate fails closed.
- Reuse the existing `playbook_review::higher_lows` and `volume_ratio`
  helpers where they fit; do not duplicate the math.

The confirmation adds a `structure-15m` long vote to the `EvidenceReport`
when it passes. The 1h worker's `trend`/`setup` remains as it is; an opposing
1h vote is opposition, not a veto, per Core Rule 5. The `MIN_AGREEMENTS = 2`
then allows `flow + structure-15m` or `price-structure + flow`, etc.

The v9 "no new risk while 1h structure is still making lower lows" rule
needs a deterministic check too. Add a `lower_lows_1h` run over the last two
or three completed 1h bars; if it is true, refuse the long even when the 15m
reclaim passes. This replaces the worker's free-form `trend = -1` as the 1h
lower-low authority for the long side. The short side keeps the existing
v9 floor/breakdown path.

### Evidence-row authority

The `EVIDENCE` block already shows the code's arithmetic. Add to
`SYSTEM_TEMPLATE`:

> If the EVIDENCE row says `TooWeak` for the side you intend, return
> `actions: []`. Do not claim a different channel count. Your 15m read is
> only a vote when the row shows `structure-15m`.

The code's existing `verdict` remains the hard gate. The plan also makes the
`code_veto` text distinguish a model overclaim from a code refusal where the
caller can do so cheaply; the evidence gate itself does not change.

### Risk cap

Remove the `effective_risk_cap` halving. `physical_validate` always uses
`cfg.max_risk_pct` (1%). The degraded calibration still feeds the
self-review/evolution path and the Queen's own sizing, but it no longer
imposes a hidden cap. Delete or repurpose the `degraded_hit_rate` /
`degraded_min_samples` fields; if they are used only by the removed cap,
remove them from `LoopConfig` and `Config`, otherwise keep them for the
evolution trigger and document that they no longer affect sizing.

Add the risk and cap numbers to the `risk_too_high` journal entry, e.g.
`risk_too_high: $4.70 > cap $4.49; max notional at stop 0.193 is $57.50`.
The exact formatting is the builder's call.

### Mark coverage

In `execute_actions`, before `physical_validate` for an `Open`/`Add`:

- If `marks.get(coin)` is present, use it.
- If absent, fetch the ticker for the coin and insert `ticker.stop_reference()`
  into the marks map.
- If the fetch fails, reject with a new `RejectReason::MissingMark` and a
  journal entry naming the coin and the error. Do not reuse `BadIntent`.
- Keep `to_order`'s "no mark" error as a second line of defence.

The plan also updates `.env.example` to state that `AGENT_UNIVERSE_MAX`
should not exceed the mark coverage until this path ships. It does not edit
the operator's `.env`.

### Mark-price/guard parity

`BinanceMarket::ticker` must return the real mark:

- Read `/fapi/v1/premiumIndex` for `markPrice` and `indexPrice`.
- Read `/fapi/v1/ticker/24hr` (or `/fapi/v1/ticker/price`) for `lastPrice`.
- Return `Ticker { last, mark: Some(mark) }`.
- If the premiumIndex call fails, return `mark: None` and log a warning;
  the guard's stale check will stop acting after three ticks, leaving the
  venue stop as the backstop. Do not silently use the last price as the
  mark.

Make the held-coin mark single-writer:

- In the watchlist sweep, do not insert `last.close` for a symbol that is a
  held position when the exit guard is running. The guard's
  `refresh_position_marks` is the writer for held coins.
- Non-held watchlist symbols keep the candle-close insert for the paper
  path and the ATR trigger.
- Add a test that a held coin's guard mark survives a watchlist sweep.

### Playbook parameter block

The active v9 body currently starts with `## edge_thesis`, so
`parse_gate_params` returns `None` and the gate uses compiled defaults. Add
the block to the v9 body:

```
---
selection.short_floor: 0.25
selection.chase_high: 0.80
selection.prior_low_bars: 20
selection.volume_bars: 10
selection.volume_ratio: 1.5
selection.require_range_reading: false
---
```

The numbers are the same ones the v9 prose already states; this is metadata,
not a strategy change. The plan updates the tracked playbook body and the
active DB row through the existing owner-approved activation path. Until
that is done, the code logs a warning when the active body has no block and
uses the defaults.

## Review focus

These are the failure modes the happy-path tests miss. Each line has a test
in the owning task.

1. A 15m reclaim on a coin whose 1h structure is still making lower lows
   must not open. A 15m reclaim on a coin whose 1h is not making lower lows
   must be able to open with flow.
2. A coin outside the watchlist with a valid mark must open; a missing mark
   must be `MissingMark`, not `BadIntent`.
3. A 0.6% risk trade must pass with a degraded live record; a 1.1% trade
   must fail. The prompt/playbook and the code now state the same 1% cap.
4. A held coin's mark set by the guard must survive the watchlist sweep;
   the guard must use the mark price, not the last price.
5. The v9 short-floor case from 2026-11-11 22:53 (SOL, completed 1h close
   84.51, prior low 82.23, volume 0.60x) must still be refused.
6. The `EVIDENCE` row must show `structure-15m` when the 15m confirmation
   passes, and the prompt must contain the `TooWeak → actions: []` rule.
7. A v9 body with the `---` block must parse to the expected numbers; a body
   without the block must use defaults and log the warning.
8. A `risk_too_high` journal entry must contain the risk and cap numbers.

## What the builder still decides

- Whether the 15m structure code lives in `levels.rs`, `sizing.rs`, or a new
  `structure.rs`.
- The vote name (`structure-15m` vs merging it into `price-structure`).
- The exact 1h lower-low run length (two or three completed bars).
- The exact `risk_too_high` journal formatting.
- Whether the ticker makes one combined call or two calls; the rate limiter
  has headroom.
- The migration/activation command for the v9 block.
- Test file names and the exact fixture candles.

## Approval

Approach B, remove the hidden 0.5% cap, and include the mark-price/guard
parity fixes are the owner's choices (2026-11-12). The next step is the
implementation plan.
