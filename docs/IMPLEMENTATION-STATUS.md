# Implementation status

Audit of the plan (`docs/superpowers/plans/2026-10-18-autonomous-agent.md`)
against the code. Updated after the gap-fix pass.

## Closed

| Gap | Now |
|---|---|
| No Binance market data | `binance/public.rs` (`MarketApi`), `parse.rs`, `brackets.rs`, `venue.rs`; wired in `main` |
| Triggers not wired | `run()` evaluates review, candle close (`AGENT_WATCHLIST` + `AGENT_TRIGGER_CANDLE`), ATR move, stop proximity, funding flip, and news every 10s |
| Workers not callable | `spawn_worker` tool + `BrainWorkerService` (pool, deadline, read-only, memo) |
| No memory retrieval | `Memory::context_pack` (playbook, theses, journal, calibration) fed into the brain each cycle |
| Perception not called | `cycle` calls `perceive` when `TYPESAFE_API_KEY` is set; journaled as `perception` |
| Tool stubs | `indicators` (SMA/EMA/RSI/ATR), `news` (RSS: Cointelegraph/Decrypt/CoinDesk, 45m TTL, keyword sentiment), `calibration` (summary + buckets) |
| Evolution only a gate | Real `shadow_run` paper replay; cadence emits `playbook_change`; `playbook_write` stores inactive candidates. Automatic shadow→promote is still not loop-driven. |
| Dashboard placeholders | Snapshot carries `closed_trades`, `calibration`, `shadow`; readiness strip reads them |
| Shallow replay | `tests/replay.rs` replays the full cycle and compares decisions + book |
| Executor no rounding/stops | `round_step` for tick/lot, bracket-aware leverage, `STOP_MARKET`/`TAKE_PROFIT_MARKET`, `SIM_FEE_BPS` paper fees |
| No evidence archive | `data/market-*` JSONL, decisions, equity, theses, calibration, fills, rejections, `metrics/daily-*.json`, `playbook/vN.md`, `workers/`, `runs/`, opt-in `traces/` |
| Kill-switch parity | `runtime::init` returns `None`, boot line asserted |

## Honest limits

- **News** uses the beebots RSS feeds (`NEWS_RSS_*`); with `NEWS_RSS_ENABLED=false` the tool returns an empty feed with a note.
- **`leverageBracket` is signed.** Paper uses the venue default (20x); live fetches it with the Queen's keys in the executor.
- **`AGENT_PROVIDER`** selects `laya` (default), `jev`/`typesafe`, `other`, or `none` for perception; `AGENT_DEEP_PROVIDER` selects the OpenAI-compatible brain.
- **Deep tool loop** sends the system prompt, a wake user turn, and the OpenAI tool schemas on every request; provider errors include the response body. The deep timeout defaults to 45s because a cycle makes several reasoning calls.
- **Orders are not a model tool.** The Queen returns validated `actions`; giving the model a direct `order` tool would bypass `check_decision` + `physical_validate`.
- **Paper account survives restarts.** Every successful fill snapshots the ledger to SQLite (`meta` key `ledger:paper`); boot restores cash, margin, positions, and stops when `AUTOBEES_START_CASH` matches. Live mode is not locally restored until venue reconciliation exists.
- **Evolution**: the cadence marks a proposal due and the `playbook_write` tool stores a candidate; the promotion gate is code-owned and tested, but a full automatic propose→shadow→promote cycle still needs a model-authored body.
- **Paper starting equity** comes from `AUTOBEES_START_CASH` (default 10000); it is not reconciled from a venue balance.
- **Daily USD cap** needs `AGENT_USD_PER_MTOK_IN` / `AGENT_USD_PER_MTOK_OUT` to be priced. With either at `0` the cap cannot trip, and the engine says so at boot and on the dashboard (`spend_unpriced`).
- **Funding booking and reconciliation** from beebots are not ported yet.
- **Position-management heuristics** from beebots are not ported; the Queen owns entry/exit.
- **`AGENT_SHADOW_TRADES`** is displayed and used by the gate, but a real shadow re-decision window is not loop-driven.

## Fixed on 2026-10-20

The gap audit in `docs/ANALYSIS-2026-10-20.md` found four correctness bugs, all
now fixed with regression tests.

| Bug | Root cause | Fix |
|---|---|---|
| The Queen could never short | `size_multiplier` sized on the *signed* score, so a unanimous bearish quorum (−3) sized at zero and every short was vetoed | `size_multiplier` uses the score's magnitude; the two sides size identically |
| A close added to the position | The model's own side ("long" to close a long) went into the order, so the fill landed on the same side as the book | `physical_validate` forces the exit side from the venue's position side; `VenueView::position_side` is required, not defaulted |
| A stop closed one position three times | A notional-sized close left a dust remainder that kept the breached stop | Reductions carry the exact base quantity (`OrderReq::reduce_qty`); the guard re-reads the live ledger and refuses to close a position twice |
| The daily spend cap was inert | `AGENT_USD_PER_MTOK_IN/OUT=0` meant "price unknown", so the cap never tripped while 200k tokens were burned | The rates are set in `.env`; an unpriced cap now warns at boot and shows on the dashboard |

Also fixed: the promote gate could only ever promote a candidate that never
traded (drawdown 0 × 1.25 tolerance); the evolution path was unreachable
(`AGENT_EVOLVE_MIN_TRADES`); the perception gate could suppress a scheduled
review; the shadow replay diverged from the live path (now the same exit-side
and fee rules); a position flip carried the old entry price and protective
levels into the new side; the journal was not redacted; `RUST_LOG=debug`
produced 21MB/day of hyper frames.

## Re-audit on 2026-10-20, before the first run

The fixes above were themselves audited before running. Four more bugs were
found in the new code, and three of them were in the money path.

| Bug | Root cause | Fix |
|---|---|---|
| A trim closed the whole position | A trim is a quote amount at the mark, but the base quantity was converted at the *entry* price. A $100 trim on a unit entered at $100 and marked at $200 closed 100% of it, not 50% | The venue view reports the position's quantity and mark separately; a trim converts at the mark and is bounded by the position's market value |
| The Queen could only trade the rotating coin | The fan-out sensed one coin chosen before the Queen decided, so every other coin's trade was vetoed for lack of evidence | The Queen decides first; the coins it names are sensed afterwards, and the pre-think rotation is still kept so the Queen sees memos in its prompt |
| The live path sent an unrounded quantity | Binance requires `quantity` to be a multiple of the symbol's step size. A position carries 28 significant digits, so the order would be rejected outright | The live executor rounds down to the venue's lot size, and the paper path rounds identically, so paper does not fill a quantity live would refuse |
| A close could be blocked by a missing price | A close needed a mark, and a coin the feed had not reached yet could not be exited | A missing mark falls back to the entry price. The order carries the exact quantity, so the fill price does not change how much leaves the book. The stop guard never depended on this path |

The venue contract grew two members: `position_qty` and `position_mark`. A
position's *quantity* and its *price* are now separate facts, which is what
the trim and close rules actually needed.

## The first live run: three decisions, zero trades

The engine ran live in paper mode on 2026-10-20. It produced five decisions
and **zero trades**. Every opening was refused by the code, not by the
market: three with `"evidence veto: channels conflict"` (BATUSDT twice,
ZECUSDT once) and two with `"evidence veto: no channel agreement"`
(XMRUSDT once). The Queen had reasoned correctly in every case.

The first decision, in full:

> *"No open positions; BAT shows the clearest microstructure edge—deeply
> negative funding forcing shorts to pay longs amid rising price and high
> open interest. Risk capped with a tight stop given overbought RSI."*

`open BATUSDT long $100 @ 3x, stop 0.190, target 0.215`.

### Three defects, two of them real

**1. The funding channel scored the opposite of what it meant (real).** The
positioning worker reports the sign of the *funding rate*: `funding_sign = -1`
for a negative rate. Negative funding means shorts pay longs, which is
bullish for a long. But `evidence_report` scored every signal key as a raw
directional vote, so the one signal that justified the trade counted
against it. The code now inverts the funding sign in `sizing.rs` — the worker
keeps reporting the raw rate, and the code owns the inversion, because an
LLM asked to do it will sometimes get it wrong.

**2. The conflict veto was side-independent (real).** `conflicts_with` returned
`true` whenever any two channels pointed opposite ways, *before* it looked at
the side at all. A coin the channels disagreed on could not be traded long
*or* short: a paralysis rule rather than a risk rule. The quorum now returns
a **verdict** — `Allow`, `TooWeak`, or `OpposesSide` — and the net score
decides the direction while its magnitude decides the size. The
`conflicting` flag is still reported, but only as information: the score
already carries the disagreement.

**3. The worker deadline (the plan's stated cause was wrong).** The first
diagnosis blamed `AGENT_WORKER_DEADLINE_MS` (20 s) being shorter than
`AGENT_DEEP_TIMEOUT_MS` (45 s), which would kill a worker while its model
was still answering. The measurement does not support it: across 514 trace
files and 119 completed worker runs, the run span was p50 4 s, p95 14 s,
max 17 s — **no** worker run came near 20 s. The deep timeout bounds the
*Queen's* model call (`runtime.rs:246`), not a worker's.

What actually killed the workers was an unbounded tool call:
`BinanceMarket` builds a `reqwest::Client` with no timeout
(`exchange/binance/public.rs:22`), so a hung market request inside a worker
blocked past the worker's own deadline. The XMRUSDT price-structure worker
received its market result and then went silent with no final response.

The deadline is still raised to 60 s, because the plan's own rule — a bound
must outlive the thing it bounds — is right, and because the hardcoded 20 s
fallback in `spawn_worker` was a fourth copy of the same number that
`AGENT_WORKER_DEADLINE_MS=0` could still reach. All four now read one
constant, `config::WORKER_DEADLINE_MS`, so the config default, the compose
default, the template value, and the pool fallback cannot drift apart.

**Bounding the market client's HTTP calls is still outstanding.** It is
outside the scope of this change, and it is the remaining reason a worker can
die with a hole in the evidence.

### The new behaviour

A conflicted quorum whose net score supports the side now trades, at the size
the score earns. The live BATUSDT case — `trend: +1`, `funding_sign: -1`
(raw), `oi_delta_sign: 0`, `news_sentiment: 0` — went from a conflict veto to
a score of +2, and opens at half the Queen's number. The same evidence
against the trade's side is refused, and the refusal is journalled as
`"evidence veto: evidence opposes the side"`.

The ZECUSDT decision is the honest counter-example: only one of its three
channels survived, and a single agreeing signal is still too thin for new
risk, so it remains a refusal — correctly. Its blocker was the missing
worker, not the veto.

### The first cycle after the fix (2026-10-20, 12:45 UTC)

The rebuilt engine ran a full cycle. The Queen scanned nineteen coins and
returned **no actions**, with the rationale:

> *"No stated edge: scanned BTC, ETH, XRP, BNB, LINK, XMR, ZEC, ETC, LTC,
> ADA, ATOM, BCH, DASH, XLM, TRX, XTZ, VET, IOTA and BATUSDT; available
> price-structure, funding and news channels conflict or lack agreement, and
> no OI delta/fresh basis supports a clean setup."*

This is a **Queen-level hold, not a code veto**: the journal carries the
Queen's own rationale, and no `"evidence veto: ..."` line was written. All
four sensing workers returned `ok` — no missing memos.

The live signals were `trend +1`, `funding_sign +1` (raw, so it inverts to
−1), `oi_delta_sign 0`, `news_sentiment 0` — a score of 0 with the channels
in disagreement. The verdict for both sides is `TooWeak`, which is the
honest reading of a quorum that cancels itself out. Under the old code this
same evidence hit the side-independent conflict veto.

The gate is no longer the thing refusing trades. Whether a trade fires now
depends on the Queen finding a coin whose evidence nets to two or more
agreeing signals.

### Two holes the first fix left open

**The market client had no timeout.** `BinanceMarket` built a plain
`reqwest::Client::new()`, with no connect and no read timeout. A hung
exchange request inside a worker blocked until the worker's own deadline
killed it, which is exactly how the missing workers of the first run
happened. The client now has a 5 s connect and a 10 s read timeout, and
the RSS fetch — which runs its feeds one after another — is bounded to 15 s
in total, so N slow feeds cannot take N times as long.

**An uncovered coin was traded at the Queen's FULL size.** A coin whose
workers all failed is *sensed* but *uncovered*: the gate's
`if report.covered` block was skipped entirely, so the trade went out at
the Queen's number unsized — a bigger position than a coin with one weak
signal, which was refused outright. The gate's own comment said "New risk
therefore requires evidence". A coin with no evidence at all is now
refused, with its own journal line (`"evidence veto: no channel reported
a signal"`), and the refusal does not depend on the side.

## Test evidence

`cargo test` → 232/232 (+1 ignored live-RSS test, run with `--ignored`).
`cargo clippy --all-targets -- -D warnings` clean.
`cd dashboard && pnpm build` → `tsc --noEmit` + vite clean.
`docker compose build` → engine, web, backup. Full stack verified on
`WEB_HTTP_PORT=18080` (dashboard 200, `/health` ok, `/snapshot`, SSE).
