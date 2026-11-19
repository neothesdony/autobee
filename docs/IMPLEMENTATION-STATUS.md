# Implementation status

> 2026-11-19: the worker subsystem was removed. The Queen reads the board and
> calls the tools herself; any row below that describes `spawn_worker`,
> `BrainWorkerService`, a worker memo or a channel shift is historical.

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
| Evolution only a gate | Loop-driven end to end: cadence or degradation calls `propose_playbook`, the body is validated and stored inactive, a forward window records live and candidate intents on the same marks, and the code gate promotes. The gate is two-dimensional by decision (ADR-0005). |
| Dashboard placeholders | Snapshot carries `closed_trades`, `calibration`, `shadow`; readiness strip reads them |
| Shallow replay | `tests/replay.rs` replays the full cycle and compares decisions + book |
| Executor no rounding/stops | `round_step` for tick/lot, bracket-aware leverage, `STOP_MARKET`/`TAKE_PROFIT_MARKET`, `SIM_FEE_BPS` paper fees |
| No evidence archive | `data/market-*` JSONL, decisions, equity, theses, calibration, fills, rejections, `metrics/daily-*.json`, `playbook/vN.md`, `workers/`, `runs/`, opt-in `traces/` |
| Kill-switch parity | `runtime::init` returns `None`, boot line asserted |

## Honest limits

- **News** uses the beebots RSS feeds (`NEWS_RSS_*`); with `NEWS_RSS_ENABLED=false` the tool returns an empty feed with a note.
- **`leverageBracket` is signed.** Paper uses the venue default (20x); live fetches it with the Queen's keys in the executor.
- **`AGENT_PROVIDER`** selects `laya` (default), `jev`/`typesafe`, `other`, or `none` for perception; `AGENT_DEEP_PROVIDER` selects the OpenAI-compatible brain.
- **Deep tool loop** sends the system prompt, a wake user turn, and the OpenAI tool schemas on every request; provider errors include the response body. The deep timeout defaults to 45s because a cycle makes several reasoning calls. Calls carry `AGENT_DEEP_TEMPERATURE` (default `0.2`, provider range `0.0-2.0`) so a repeated market read does not drift into a different decision.
- **Reasoning level** is set with `REASONING_EFFORT` (`none`, `low`, `medium`, `high`; unset = the provider's own default). It rides on the request as the OpenAI-compatible `reasoning_effort` field, not in the model name, so a level change never changes which model answers. A level the model does not support resolves to that model's default rather than failing; a misspelt level refuses to boot.
- **Orders are not a model tool.** The Queen returns validated `actions`; giving the model a direct `order` tool would bypass `check_decision` + `physical_validate`.
- **Paper account survives restarts.** Every successful fill snapshots the ledger to SQLite (`meta` key `ledger:paper`); boot restores cash, margin, positions, and stops when `AUTOBEES_START_CASH` matches. **Live boots from the venue**, not from the snapshot: positions, size, protection and wallet balance are adopted from `positionRisk` / `account` / `openOrders`, and a live engine that cannot read the account refuses new risk.
- **Evolution**: loop-driven. `maybe_evolve` proposes through a model turn, validates and stores the body inactive, opens a forward window that records live and candidate intents on the same marks, and replays both when the window fills. Known gaps, tracked: the proposal carries no evidence or reason beyond a fixed string (#3), a failed proposal retries every cycle instead of waiting for the cadence (#4), and the candidate's model calls are not attributed to a `shadow` spend bucket (#5). The gate itself is two-dimensional by decision (`docs/adr/0005`).
- **Paper starting equity** comes from `AUTOBEES_START_CASH` (default 10000); it is not reconciled from a venue balance.
- **Daily USD cap** needs `AGENT_USD_PER_MTOK_IN` / `AGENT_USD_PER_MTOK_OUT` to be priced. With either at `0` the cap cannot trip, and the engine says so at boot and on the dashboard (`spend_unpriced`).
- **Funding** arrives inside the venue's wallet balance, so reconciliation is what books it; the engine also reads `income?incomeType=FUNDING_FEE` between reconciles and journals the amount for attribution rather than adding it to cash a second time.
- **Position-management heuristics** from beebots are not ported; the Queen owns entry/exit.
- **`AGENT_SHADOW_TRADES`** is wired: inside a window each cycle records the live and candidate intents, and the window fills when it has that many *decisions*. It is not a trade count, and the promotion gate's trade floor is what prevents a thin sample from being promoted.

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

### Still zero trades: the reading and the vote

With those two holes closed the engine ran again and still made **zero
trades** — ten decisions, `equity 500`, no thesis ever written. The
refusals changed to two new strings, `evidence veto: no channel agreement`
and `evidence veto: evidence opposes the side`, and both are *correct*
verdicts. The trades are still refused for two further reasons, and they
are independent of each other.

**The reading.** The price-structure channel reports one key, `trend`,
meaning *direction*: "1 (up), 0 (flat), or -1 (down), judged from EMA20
slope, close vs EMA20, and recent higher or lower lows". The Queen reads
it as *setup*. For a mean-reversion trade those are opposites: an
oversold coin making lower lows is a downtrend (the channel says −1) but
a bullish entry (the Queen wants long). The evidence: of nineteen
price-structure memos, ten reported a downtrend, and three of those ten
were on coins with RSI14 < 35 — worker 51 (DASH, RSI 26.07), worker 60
(BCH, RSI 24.64), worker 67 (BCH, RSI 28.69) — exactly the three
oversold coins the Queen acted on. The channel has the `Indicators` tool,
which returns `rsi14`; the worker could see the oversold reading and the
prompt never asked for it.

The channel now reports a `setup` reading as well (1 washed out, −1
extended), and the quorum scores the one that matches the trade.

**How the reading is chosen.** A dedicated binary question over the
trade's thesis — *does this trade win if price reverts toward a level it
has moved away from?* — returns a calibrated probability, and the code
thresholds it at 0.5. The seven-way edge taxonomy was rejected after
measurement: the judge **overwrites** the Queen's declared class
unconditionally, the Queen declared `trend` for all three refused trades
even though their theses say "oversold … capitulation … short-squeeze",
and a binary Choice was flat where the Noul was calibrated (confidences
0.01–0.22 against Nouls of 0.9989, 0.9939, 0.8032 and 0.0077). The
Noul also gives an honest number for the genuinely ambiguous case
(0.3849) instead of a false certainty.

**The vote.** The score summed four signal keys, but the keys are not
four independent facts. `funding_sign` and `oi_delta_sign` come from ONE
positioning worker, so that channel could vote twice on one read; and a
mean-reversion setup's three agreeing channels — washed out, crowded
shorts, no bad news — are usually the *same underlying fact* seen three
times. `oi_delta_sign` was 0 in 30 of 41 reported values (the worker said
"no prior OI sample available"), so a coin's realistic maximum key score
was three, and the price-structure channel alone could veto a coin by
contributing −1 to a two-signal bull case. The score is now **one vote
per channel**: the channel's vote is the sign of the sum of its keys, so
a channel that disagrees with itself cancels out instead of counting for
both sides.

**The honest expectation.** Both fixes are needed. With only the reading
fixed, every refused trade is still refused: replaying the live cases
with the real memos, d8 DASH goes −1 → 0 and d9 BCH 0 → +1, both still
below the two-vote threshold. With both, d9 BCH reaches +3 and is allowed
at full size, while d8 DASH (+0) and d10 BCH (+1, and the judge puts its
reversion probability at 0.3849, below the threshold) are still refused.

The refusal journal line now names the reading that was scored — `"evidence
veto: no channel agreement (setup reading)"` — because the judge is
probabilistic and can change between runs, and a refusal that does not say
which rule applied cannot be audited afterwards.

## The judgement repairs (2026-10-20)

Six fragilities were found by reading the code against the live evidence in
`data/` — the archived traces and the decisions table. Each was verified
before it was fixed.

**The unknown action.** The live trace `20261020-133200-127690.json` carried
a valid `open BCHUSDT long $100` beside a `journal` action. `Action` had no
`#[serde(other)]`, so serde rejected the whole `actions` array and the
engine returned `"parse failure"` with 0 actions. The valid trade was lost
to a typo. `Action` now has a catch-all, and an action the engine cannot
read is **dropped** rather than held with the rest — at the schema layer,
so the parser never loses the decision, and again in the loop, because
`DecisionMaker` is a trait and a non-brain maker can return an unknown
action without going through the parser at all.

**The keyword scorer.** `score_headlines` matched substrings, so "Banking",
"Abandoned", "Hackers", "Deutsche Bank" and "Marathon" all scored bearish.
Measured against the 206 distinct headlines in the traces: 35 of the 51
keyword matches were substring hits. The scorer now matches whole words,
which corrected 21 of those 206 headlines.

**The flow channel.** The `News` tool's judge path was only in the macro
branch, so the per-coin path returned `deterministic_readings` — one
keyword sentiment copied to every coin. Measured: `sentiment = 0.4545` was
handed to 6 different coins identically, and BTCUSDT had an all-zero
mention counter 93 times because "Bitcoin" never matched the ticker. The
per-coin path now asks the judge, and the reading names its coin and its
source. The deterministic fallback is per-coin too, so a coin the feed
never mentions reads neutral instead of inheriting another's reading.

The judge's reading is a **direction**, not a relevance. The flow channel
votes per coin and the quorum signs the number, so a probability that the
feed merely *mentions* the coin would make every mentioned coin vote
bullish — bearish news and bullish news would score the same. The judge
ranks the candidates, the code keeps the ones that clear the relevance
threshold, and a second question reads the direction of those. A judge
that cannot tell the direction abstains rather than voting at random.

**The mention matcher.** `mentions()` matched tickers only. A name table
now maps "Bitcoin" to BTC, "Ethereum" to ETH and so on, so BTCUSDT claims
59 of the 206 live headlines rather than the handful that spelled the
ticker.

**The perception gate.** For a two-option Choice the confidence is
`2·p_max − 1`, so `confidence >= 0.8` required `P(opportunity) <= 0.10`:
the gate could never fire between 0.10 and 0.50. It was a
near-certain-nothing detector, not a no-edge detector. It now gates on the
opportunity probability alone, and `AGENT_PERCEPTION_CONFIDENCE` is gone.

The confidence clause had one accidental job: a default confidence of 0.0
could never clear it, so a missing or failing judge never skipped the
deep loop. Gating on the opportunity alone removes that protection — the
default opportunity is also 0.0, which is below the gate. So `perceive`
now returns `Option<Perception>`: `None` means NO JUDGEMENT, which is a
different thing from a reading of "no edge", and the gate fires only on a
real reading.

Superseded on 2026-11-14: the gate reads a structured state (account, marks,
tape, headlines) and vetoes only on a `no_edge` reading confirmed in a second
encoding. See ADR-0007.

**The edge classifier.** `classify_edges` overwrote the Queen's edge class
with a seven-way Choice, a taxonomy the setup-reading plan had already
measured and rejected: the judge agreed with the Queen 8/9 times, but the
Queen declared `trend` for all three refused trades even though their
theses said "oversold … capitulation … short-squeeze". It is removed. The
edge class is the Queen's to declare, and it feeds the edge-attribution
metric that retires never-paying classes.

## The dashboard cards (2026-10-20)

Three cards on the board were reading the wrong thing. Each was verified
against the live database and the served bundle before it was changed.

| Card | What it showed | Root cause | Fix |
|---|---|---|---|
| **Code vetoes** | `0` — "Nothing has been stopped at the gate" | The card read journal kind `validation_reject`, but the evidence gate journalled its refusals as `hold` — the same kind as the Queen's own decisions. The live database had **12** `evidence veto:` rows and **0** `validation_reject` rows, in every backup too. The empty state asserted the opposite of the truth | Code refusals get their own kind, `code_veto`. The card reads that kind, so a Queen-level hold is never counted as a code refusal |
| **Calibration** | `0.000` with `0 scored entries` | `calibration_summary()` returns `COALESCE(AVG(brier), 0)`, so an empty table reports 0 — which is also a *perfect* Brier score. The header's Process stat and the Ops Readiness row printed the same number with no sample count | The card shows `—` and "no samples yet" with zero samples; the header and Ops surfaces print the sample count beside the Brier |
| **Live thesis** | The same thesis text as the Decision ledger | `mind.thesis` renders the open theses and `mind.decisions` renders journal kind `thesis` — the same text from the same source | The ledger says only *which* edge was declared while the edge is still open; a closed thesis keeps its full text in the ledger, because the Live thesis card no longer carries it |

**The guard exit was never scored.** `append_calibration` was called only on
the model-initiated close path. The stop-guard path recorded a trade but no
sample, so every exit the guard produced — including the BCHUSDT trade of
2026-10-20, the only trade the Queen had ever closed — was invisible to the
calibration metric. The Queen learns nothing from her stop-outs, which are
exactly the trades that score her calibration.

A guard exit has no decision of its own, so it can only be scored against
what the Queen said when she opened the edge. `queen_thesis` now carries that
`confidence`. A guard exit with no thesis behind it stays unscored rather
than inventing a default: a fabricated 0.5 would be a calibration fiction.

**The migrations.** `create_schema` uses `CREATE TABLE IF NOT EXISTS`, so an
existing database keeps its old shape. Three idempotent migrations run on
open: the `confidence` column is added, the old `hold`-kinded evidence vetoes
are reclassified to `code_veto`, and a thesis that predates the column
recovers its stated confidence from the decision that opened it. The live
database now reads BCHUSDT 0.58 and DASHUSDT 0.60.

## Three cards removed (2026-10-21)

Three cards came off the board: **Last thought** (`mind.thought`), **Decision
ledger** (`mind.decisions`) and **Model spend** (`ops.spend`). The Mind rail
now holds Live thesis, Playbook and Calibration; Ops holds Readiness, Closed
trades, System and Configuration.

Nothing was lost. The Last thought text is the Queen's rationale, which is
already journalled and shown in the Activity stream, so the card duplicated
it. The Decision ledger read journal kinds `thesis`, `hold` and `code_veto` —
the same rows the Activity stream carries, filtered to five. The Model spend
card showed spend, cap, tokens, provider, model and reasoning effort, all of
which the header, the Risk card and the Queen card already carry.

**One signal needed a new home.** The Model spend card was the only board
surface for `spend_unpriced` — the warning that the daily cap is inert
because a token price is missing. The live `.env` has
`AGENT_USD_PER_MTOK_OUT=0`, so that cap is not enforcing anything right now,
and a card that claims "$0.00 / $2.00" while the cap is inert is exactly the
fiction the field was added to prevent. The header's Model stat now reads
`unpriced` with `cap inert · <tokens> tok`, and the Risk card's spend meter
turns red and says `cap inert`.

The engine's `last_thought` and `recent_decisions` snapshot fields were left
in place: `last_thought` is still written on every cycle, `recent_decisions`
still feeds the archive, and both are part of the published snapshot shape.
Nothing reads them on the board any more.

## The quorum agreement count (2026-10-21)

**The rule that changed:** the quorum counted the SUM of the channels' signed
votes, and it now counts the channels that AGREE with the side. Under the sum
one opposing channel destroyed one agreeing channel: two channels for the side
plus one against it netted zero and the trade was refused as too weak. The
count reports a disagreement as a disagreement instead of subtracting it from
the agreement. The size multiplier now keys off the agreeing-channel count
(two agree → half size, three → the Queen's full size) instead of the score's
magnitude.

**Why it mattered here:** the market was in a broad uptrend (25 of 28 coins
above their 1h EMA20, BTC +2.8%) with mostly positive funding, so
`price-structure` read `trend = +1` while `positioning` read `-1`. The two
cancelled. **46% of coin-cycles had a long's price-structure vote cancelled by
the positioning vote** — the quorum refused precisely the trade the market was
offering. The same arithmetic structurally banned every short: the old score
reached -2 on **1 of 192 coin-cycles (0.5%)**, so a short was almost never
tradeable at all.

**The reading that was removed:** the reversion Noul. The gate used to ask the
judge which of the price structure's two readings applied and threshold the
answer. It is gone, and with it `perception::REVERSION_QUESTION` and
`perception::reversion_probability`. The reason was measured, not assumed: over
the 14 real price-structure memos, three narrow questions in one request
agreed with the worker's own `trend` and `setup` numbers on **14 of 19** cases,
and all 5 disagreements were coins the worker had never analysed. A per-side
Noul pair was worse: for the same BAT thesis the judge answered
`P(long) = 0.92` alongside `P(short) = 0.69`, and for WLD `P(long) = 0.99`
alongside `P(short) = 1.0`. Both readings above 0.5 means the channel supports
both sides, which collapses the quorum. The worker's two numbers carry the same
information without a round trip, a failure mode, or a token cost.

**The two readings are now complementary, not competing.** A long is supported
by a rising trend OR by a washed-out setup; a short by a falling trend OR by an
overbought setup. The price-structure channel votes for a side when EITHER
reading supports that side, and it can support both sides at once. So a coin
that is rising AND washed out no longer loses the `setup` support that
justified the trade, and the judge no longer chooses the scoring key — a
judgement that picked the key was picking the rule.

**Measured on the fixed population of decisions 1..108 (175 coin-cycles, 350
coin-cycle-sides):** long 29.1% → 33.1%, short 25.7% → 29.1%. The gap between
the two sides narrowed from 21 points to 4. **No coin-cycle the old rule
allowed is lost** (`old-only` is 0 in the replay). On the 18 real open
proposals in that population both rules allow the same 8 — the change is in the
rule, not the proposal rate on this sample. On the full live history through
decision 117 (192 coin-cycles): long 28.1% → 31.8%, short 25.5% → 28.6%.

**The balanced-coin refusal and the opposing-open guard.** A coin whose
evidence supports a long AND a short with two channels each way cannot pick a
side, and the quorum refuses it. This is a hazard the new rule makes
reachable: a same-size opposing open on a held coin FLIPS the position and
clears its stop and take-profit (`src/ledger.rs:110-131`), so the position
would close without the Queen asking and without any protection. A second
guard now refuses it at the venue level: `physical_validate` returns
`RejectReason::OpposingSide` for an `Open` or `Add` on a coin already held on
the other side. To turn a long into a short the Queen must close and then
open, in two actions. The Queen's prompt now says so too.

**The live result.** The engine was rebuilt and restarted on the new build at
18:26 UTC. The first post-restart cycle (decision 117) was a QUEEN-level
hold — the Queen found no two-channel agreement in her 20-name sweep and
proposed nothing, so the code gate was never consulted. The code vetoes in the
journal now read `"fewer than two channels agree"` and `"the channels oppose
the side"`; the old texts (`"no channel agreement"`, `"evidence opposes the
side"`) are gone from the binary.

**The live coin-cycles the new rule newly allows.** Replaying the recorded
memos over the full live history (192 coin-cycles) finds **13 coin-cycles the
new rule allows and the old rule refused**, and none the other way. Two real
ones, run through the actual `sizing` code:

- **ZECUSDT, decision 11 (a long).** `trend = +1`, funding `+1` (inverting to
  `-1`, favouring shorts) with `oi_delta_sign = 0`, and `news_sentiment = +1`.
  The old sum was `+1 - 1 + 1 = +1` — one net signal, refused as too weak. The
  count is **two channels for the long** (price structure and flow) against
  one (positioning), so the long is now `Allow`. This is the case the plan was
  written for: the long's price-structure vote was cancelled by the
  positioning vote.
- **ETHUSDT, decision 5 (a short).** `trend = -1`, funding `+1` (inverting to
  `-1`, favouring shorts), `oi_delta_sign = 0`, `news_sentiment = +1`. The old
  sum was `-1 - 1 + 1 = -1` on the trend reading and `0` on the setup reading —
  **a short refused on both readings**. The count is **two channels for the
  short** (price structure and positioning), so the short is now `Allow`. The
  long side has one agreement and one opposition, so it stays `TooWeak`.

**The first new-build worker coin, JCTUSDT, shows why the gain is measured in
coin-cycles and not in fills.** Its evidence is `trend = -1`, `setup = 0`,
funding `+1` (which inverts to `-1` for longs) with open interest rising, and
`news_sentiment = 0`. The positioning channel's two keys cancel to zero, so it
casts no vote, and the silent flow channel casts none either. The price
structure alone votes short: **one agreement, so the short is still `TooWeak`
and the long is `OpposesSide`** — under the new rule exactly as under the old.
This is the honest shape of the change. The rule is now symmetric and no
longer subtracts an opposing channel, but a coin needs two channels that
actually agree before the quorum allows it, and the channel that would have
completed JCTUSDT's short (a bearish news or a clean positioning read) said
nothing.

**Cycles to observe:** the Queen reviews hourly (`review_secs = 3600`) and
proposes an open in roughly 6% of cycles, so a fill is not expected quickly.
The live check is that the code vetoes say the new thing and that a trade
appears when two channels genuinely agree — not that the engine suddenly
becomes busy. The measured gain is 13 more coin-cycles out of 175, and 8 of 18
real proposals allowed both before and after.

## Live readiness (2026-10-25)

The live money path was audited and repaired. Paper was already sound; live
was not, and the audit's four blocking defects are now closed.

| Defect | Root cause | Fix |
|---|---|---|
| A live restart forgot every position | `load_boot_ledger` returned a blank book with `AUTOBEES_START_CASH`, and nothing ever read the venue | `Executor::account` reads `account` + `positionRisk` + `openOrders`; `Ledger::from_account` adopts positions, wallet balance, leverage and the *resting* stop/take-profit. Boot, and then every `AGENT_RECONCILE_SECS`, replaces the local book with the venue's |
| A venue-side stop left the local book permanently stale | The venue stop fires on its own; no fill ever reached the ledger, and the guard's retry was swallowed | Reconciliation adopts the venue book and journals the divergence; a live engine that cannot read the account refuses new risk |
| Stale close-all orders closed the *next* position | `place()` attached `STOP_MARKET`/`TAKE_PROFIT_MARKET` per order and nothing ever cancelled them. Binance does not auto-cancel API-placed `closePosition` orders | `Executor::sync_protection` is now the only protection path: cancel all orders for the symbol, then place the ones the book wants. Called after every fill, every protection update, and by reconcile. `place()` no longer places stops |
| A lost order response could double-open | 10 s timeout, no idempotency key | `OrderReq::client_order_id` (`ab<decision>-<index>`) is sent as `newClientOrderId`; a timeout looks the order up by that id before the engine is allowed to believe anything |
| Stop placement failures were silent | `let _ = signed_post(...)` | `sync_protection` returns the error, the loop journals it under `protection`, and alerts |
| Every live fill was free | `value["commission"]` — the futures order response has no such field | Commission is read from `/fapi/v1/userTrades` for that order id. Non-USDT commission (BNB) is reported, not silently dropped |
| Leverage was recorded as requested, not as applied | `prepare()` ignored both responses | The set-leverage response is parsed; reconciliation corrects it from `positionRisk` as well |

Also in this pass: the guard refuses to act on stale marks (three ticks, floor
60 s) and alerts once per episode; a zero fill price can no longer become a
mark; signed requests measure the venue clock and send an explicit
`recvWindow`, re-syncing on `-1021`; a dual-side (hedge) account is refused;
the REST clients share one token bucket and retry a public read twice on a
rate limit or server fault; the kill switch idles and serves the board instead
of exiting into `restart: always`; `AGENT_SELF_EDIT` was removed from compose
(it never existed in `Config`); the high-water mark is mode-scoped, so a paper
peak cannot open a live account in drawdown; the `order` tool is refused by
name so a hallucinated call cannot bypass `check_decision` (it was already
absent from the Queen's tool list); and the owner gets `pause`, `resume` and
`flatten` behind `CONTROL_TOKEN`, plus webhook alerts.

Still true, and deliberately: **there is no daily loss stop.** The only hard
cap on exposure is `AGENT_MAX_POSITIONS`. Every stop is judged on the mark and
enforced by the venue's resting stop with the local guard as a backstop.

## Test evidence

`cargo test` → 341/341, 0 failed (0 ignored on this run).
`cargo clippy --all-targets -- -D warnings` clean.
`cd dashboard && pnpm build` → `tsc --noEmit` + vite clean.
`docker compose build` → engine, web, backup. Full stack verified on
`WEB_HTTP_PORT=18080` (dashboard 200, `/health` ok, `/snapshot`, SSE).

The live-readiness pass adds `tests/live_contract.rs` (3), eight fixture tests
in `src/exchange/binance/parse.rs`, the rate limiter's three, the control
surface's three, and one live-mode refusal in `tests/loop.rs`. Boot smoke
tests: the kill switch serves a `disabled` board, a live boot with an
unreachable venue pauses instead of trading, and `pause`/`resume` move the
snapshot flag.

The quorum change adds 7 tests to `tests/sizing.rs` (33 in the file) and 3 to
`tests/loop.rs` (29 in the file), and 2 to `tests/validate_physical.rs` (19 in
the file). Five `tests/loop.rs` tests that asserted the OLD reading rule were
removed: the reversion threshold, the judge's fallback reading, the
no-thesis fallback, the "trend long on the same evidence" case, and the
"refusal names the reading" case. None of them tested behaviour that survives
— they tested the arbitration that the change removes.

## Agent flow remediation (2026-11-10)

The verification pass against `b64d318` found twelve defects across the
decision loop, risk gates, booking and tooling; the remediation is
`docs/superpowers/plans/2026-11-10-agent-flow-remediation.md`. What changed:

- **The integration suite is tracked.** `.gitignore` no longer excludes
  `tests/`; `cargo test --all-targets` is **582 passed / 49 suites**, and a
  fresh clone runs the whole suite. The 341/341 figure earlier in this
  document is stale.
- **The lint gate is green.** `cargo clippy --all-targets -- -D warnings`
  reports nothing. It was 15 lints before this pass; most lived in the
  ignored test tree.
- **Risk is sized by the Queen, not capped by the code.** The engine still
  requires a stop on every open and add, still prices the loss at that stop,
  and still refuses a stop that does not sit on the losing side of the mark.
  It no longer refuses an entry because the loss exceeds a percentage of
  equity: the per-trade risk decision belongs to the Queen. The cost guard,
  position cap, margin check and leverage ceiling remain.
- **The percentage cap is gone.** `AGENT_MAX_RISK_PCT`, `RiskContext::equity`,
  `RiskContext::max_risk_pct` and `RejectReason::RiskTooHigh` were removed;
  calibration still drives the playbook review/evolution path and the Queen's
  own sizing.
- **An invalid action no longer holds a valid exit.** `partition_invalid`
  drops only the actions that break a schema rule, so a malformed `open`
  cannot discard a `close`. The `confidence ∈ 0..=1` rule now binds only
  where the number is recorded: new risk.
- **Attribution follows the entry thesis on every path.** A close with no
  thesis is `other`; the exit intent's declared class is not an edge.
- **`Ledger::apply_fill` is infallible.** The ledger deliberately supports
  flips, so it cannot tell an exit from an entry; `book_exit` refuses a fill
  for a coin the book does not hold, and the reduce-only invariant stays with
  the callers.
- **One booking path.** `book_applied` books every exit — cycle, guard,
  recovery, reconcile — so a trade row, its calibration sample and its thesis
  close cannot diverge by path.
- **The cycle is split.** `loop.rs` is 3,091 lines (was 4,011);
  `booking.rs` and `execute.rs` carry the moved code. No behaviour change:
  the suite is unchanged across the move.
- **A repaired decision is visible.** `parse_decision` reports whether a
  repair produced the accepted JSON, and the brain logs it at `warn`.

`MODE=live` still points at `demo-fapi.binance.com`. None of the above has
been exercised against a funded venue.

### Operator note (not automated)

The unscoped high-water mark is a leftover row with no writer; the
mode-scoped keys are authoritative. Delete it by hand if the board is
confusing:

```sql
DELETE FROM meta WHERE key = 'metrics:peak_equity';
```

## Booking parity (2026-11-14)

The wallet is the truth; `queen_trades` is the record. Before this change a
restart reset `start_equity` to the wallet, so any move the engine had not
booked (a close whose fill the venue never reported, a funding payment, a gap
while the process was down) silently disappeared from the record: the demo
wallet gained 18.9 USDT across four days while its trade rows summed to -5.9.

- **The checkpoint survives restarts.** `meta["wallet:<mode>:<venue>"]` stores
  the wallet and the booked total at the last successful reconcile. The next
  boot compares against it instead of resetting the baseline.
- **A gap is booked, not journaled and forgotten.** A residual of 0.05 USDT or
  more becomes one `queen_trades` row with `edge_class='adjustment'` (coin
  `wallet`), so the table still adds up to the wallet. It is excluded from
  `closed_count`, `closed_trades`, calibration and edge attribution: it
  explains cash, it is not an edge.
- **A venue switch is not a loss.** Demo (`demo-fapi`) and mainnet share
  `mode='live'`. `meta["wallet:<mode>:active"]` detects a switch in either
  direction and writes a fresh baseline instead of comparing one wallet to the
  other venue's trades.
- **The operator can see it.** `cargo run --bin parity` prints wallet, booked,
  adjustments, checkpoint and drift; `--repair` books the drift once, by hand.

Still true: the pre-2026-11-14 rows carry no venue, so history that mixed
demo and mainnet cannot be split by a repair. `parity` reports from the new
baseline; resetting the old live rows remains the operator's choice (see the
record-repair section of the live-loss-remediation plan).

