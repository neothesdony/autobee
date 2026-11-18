# Evidence integrity — 2026-11-18 SOLUSDT volume reading

Status: accepted findings; fixes planned in
`docs/superpowers/plans/2026-11-18-market-evidence-integrity.md` and
`docs/superpowers/plans/2026-11-18-price-structure-vote.md`.

## Summary

At `2026-11-18T01:46:43Z` the Queen refused every coin, citing SOLUSDT's
15m volume as `0.06×` its 20-bar average. That ratio is an artifact: the
numerator is the still-forming 15m bar and the denominator is the mean of
the same 20 returned bars, including that bar. The last completed bar reads
`0.76×`, still below the playbook's 1.5× threshold, and the 15m reclaim
fails on `higher_lows = 0` regardless.

The action (hold) was defensible. The rationale was not: the same prompt's
EVIDENCE block listed two other `long=Allow` rows, one of them
(BREVUSDT) with a code-confirmed 15m reclaim at 2.46× volume.

## Verified trace

Source: `data/traces/20261118-014643-730782.json`.

- Context time: `2026-11-18T01:46:33Z`.
- Only tool call: `market {coin: SOLUSDT, tf: 15m, n: 20}`.
- Last returned bar: open `01:45:00`, volume `13,323.83`,
  quote volume `991,627.07` (about 1% of a normal bar; 1m43s old).
- Mean of all 20 returned bars: `218,370.88` — exactly the cited "~218,370".
- Mean of the 19 bars before the last: `229,162.83`. The cited number
  cannot be a prior-bar baseline.

| Quantity | Value | Meaning |
|---|---:|---|
| Cited numerator | 13,323.83 | forming 01:45 bar |
| Cited denominator | 218,370.88 | mean of all 20 bars, forming bar included |
| Cited ratio | 0.061 | partial ÷ contaminated mean |
| Last completed bar (01:30) | 172,482.58 | what the gate reads |
| Mean of preceding 20 completed | 226,540 | playbook `volume_bars: 20` |
| Corrected ratio | **0.761** | still < 1.5 |
| 10-bar baseline | 262,002 → **0.658** | engine default |

The same method appears in the journal in `data/decisions/20261118.jsonl`
as `0.41`, `0.56`, `0.95`, `0.24`, `0.06` for the same kind of setup within
about an hour. That spread is a live partial bar, not a market moving 15×.

## Why SOL fails the playbook

Recomputed from 50 × 15m klines as of `01:46:43Z`:

- last completed lows: `75.09 → 74.94 → 74.62 → 74.40 → 74.28`;
  `higher_lows = 0`.
- last completed close `74.36` vs EMA20 `74.331` — passes by 0.04%.
- volume ratio `0.761 < 1.5`.
- therefore `reclaim_confirmed()` is false (`src/agent/levels.rs:65-85`),
  and no `structure-15m` memo was emitted for SOL.
- the price-structure memo itself says `[trend=1, setup=0]`: up-trend, no
  long setup.

The prompt states: *"Your 15m read is only a vote when the row shows
structure-15m."* SOL had no such row. The model nevertheless built a 15m
volume reading by hand and treated it as the decisive gate.

## The board the model was given

From the same prompt:

```
- SOLUSDT: long=[flow, price-structure] short=[] | long=Allow short=OpposesSide
- ZECUSDT: long=[flow, price-structure] short=[] | long=Allow short=OpposesSide
- BREVUSDT: long=[structure-15m, price-structure] short=[price-structure] | long=Allow short=TooWeak
```

BREVUSDT's `structure-15m` memo: `reclaim=1, higher_lows=3,
volume_ratio=2.46`. It is the only coin on the board with a completed,
code-verified setup above the threshold. It is also `rsi14=97.11,
setup=-1` (overbought), which is a legitimate reason to refuse it — but
that reason was never stated.

## Root causes

1. **The `market` tool leaks the forming bar.** `src/agent/tools.rs:485-505`
   returns raw venue candles with no `complete` flag and no completed-bar
   boundary. The engine's gates drop the forming bar with
   `completed_bars_with` (`src/market/candles.rs:20`), but the tool does not.
2. **A failed reclaim is invisible.** `structure_memos`
   (`src/agent/loop.rs:601-618`) emits only on success, so the prompt shows
   an absent row rather than a failed check. The model filled the gap by
   hand.
3. **A trend-only price-structure read votes long.** `src/agent/sizing.rs:281`
   uses `trend > 0 || setup > 0`. With `setup=0` and no reclaim, SOL and ZEC
   still get a second long vote and an `Allow` row.
4. **Prior memos lose their coin.** `recent_memos`
   (`src/agent/memory.rs:1076-1102`) rebuilds `WorkerMemo` with
   `coin: String::new()`, and `queen_workers` has no coin column
   (`src/db.rs:76-86`). The `RECENT WORKER MEMOS` block in the incident
   prompt mixed SOL's positioning and price-structure with ETH's flow
   prose, unlabeled.
5. **`range_pos_1h` has two windows.** The price-structure memo says `0.36`;
   `structure-1h` says `0.8654` in the same prompt. `0.8654` is verified as
   the range over 50 completed 1h bars (`src/agent/loop.rs:570-583`). The
   worker question (`src/agent/channels.rs:32-46`) does not pin the window,
   and the `indicators` tool defaults to `15m`.
6. **The prompt-only guard was ignored.** `src/agent/runtime.rs` already
   says "completed bar", "the EVIDENCE rows are the complete board", and
   "Do not claim a different channel count". The model violated all three.
   A prompt cannot fix an unavailable number.

## Decisions

- **D1** The `market` tool returns every bar with `complete: true|false`
  and a `stats` block computed by code on completed bars using the active
  `GateParams`. The model reads the ratio; it does not compute one.
- **D2** `structure_memos` emits a `structure-15m` memo for every candidate
  that reaches the 15m check, with `reclaim=0` and the failing condition
  when it does not confirm.
- **D3** `queen_workers` gains a `coin` column, surfaced by `recent_memos`.
  No destructive migration; `add_column_if_missing` only.
- **D4** The price-structure worker stops reporting `range_pos_1h`; the
  code-computed `structure-1h` value is the only one. The worker still uses
  range position to judge `setup`.
- **D5** A price-structure long vote requires `setup > 0` or
  `(trend > 0 && reclaim > 0)`. Trend alone is context, not an entry.
  This is a policy change and ships as its own plan.

## Non-goals

- Do not change `VOLUME_RATIO` (1.5) or any other gate threshold. The
  completed 0.76× is a real fail.
- Do not fix this with prompt text alone. The tool must make the wrong
  number unavailable.
- Do not edit the live playbook row in the database from a code change.
  The next playbook proposal records the rule; the code enforces it.
