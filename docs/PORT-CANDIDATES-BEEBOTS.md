# Port candidates: beebots → autobees

**Date:** 2026-10-22
**Source:** `~/beebots` (TypeScript, ~16k LOC src / ~20k LOC test) → `autobees` (Rust, ~10k LOC src)
**Method:** read both trees, both `docs/ARCHITECTURE.md` and `docs/IMPLEMENTATION-STATUS.md`, both
`.codegraph` indexes. Every claim below is anchored to a file in one of the two repos.

---

## 0. The two systems are not the same shape

This matters before any port list, because most of beebots is *not* portable to autobees
and the reason is architectural, not technical.

| | beebots | autobees |
|---|---|---|
| Autonomy level | **L1** — code builds a menu of legal moves; the model picks one label | **L3** — the Queen forms its own thesis, sizes and stops itself |
| Decision maker | Jev (single-shot typed questions) | Deep chat model with a tool loop + worker bees |
| Bodies | 3 bees, each a pluggable strategy object | 1 Queen |
| Code's job | owns every dollar: size, leverage, stop, veto, force | owns only the *hands*: execution, bookkeeping, venue rules |
| Risk layer | `src/risk.ts` — 602 lines, pure, veto/shrink/force | `src/agent/validate.rs` — 273 lines, physical/operational only |

beebots' own design doc (`autobees/docs/2026-10-18-autonomous-agent-design.md` §3) says
explicitly: *"**beebots' bee logic is not ported.** `src/bees/` stays behind: the Queen starts
from an empty playbook and earns her own rules."* and §7.4: *"**No notional ceiling, no leverage
ceiling, no daily stop, no confidence gate, no forced entry.** The Queen may risk the account;
that is the experiment."*

So: **the `src/bees/` and `src/risk/` layers of beebots are the wrong thing to port.** They
encode L1 discipline that autobees deliberately traded away. Porting them would convert the
experiment back into the thing it replaced.

What *is* portable is everything that is **venue-neutral, model-neutral, and about the market or
about measuring the agent** rather than about dictating its behaviour:

1. measurement (eval, stats, baselines)
2. market data quality (validation, plausibility, derived signals, regime)
3. position lifecycle mechanics that the Queen cannot be trusted with (funding booking, time decay, TP ladder)
4. infrastructure the Rust port is missing (rate limiting, retry/backoff, alerts, macro, WS)
5. the *learning* layer — beebots' closed-trade → outcome → tune loop

---

## 1. Tier A — high value, low risk, no behavioural change

### A1. `src/eval/stats.ts` → the metrics library (11 metrics)

**beebots:** `src/eval/stats.ts` (155 lines) — `dailyReturns`, `combineEquity`, `annualisedVolPct`,
`sharpe`, `sortino`, `maxDrawdownPct`, `profitFactor`, `wilsonLower`/`wilsonUpper`, `calmar`,
`omega`, `ulcerIndex`, `cvar`, `serenity`, `smartSharpe`, `maxUnderwaterDays`.

**autobees today:** `src/agent/metrics.rs` is 43 lines. It has exactly two things: `brier()` and
`edge_attribution()`. There is **no Sharpe, no Sortino, no profit factor, no max drawdown, no
Wilson interval anywhere in the Rust tree** (grep-verified: `sharpe` → NONE, `sortino` → NONE,
`profit_factor` → NONE, `wilson` → NONE).

**Why it matters:** autobees' entire anti-goal is *"Confidence inflation. Learning that only makes
it more certain, with no calibration gain, is the primary failure mode."* (design §4). A Brier
score alone cannot detect that. The beebots set is the only way to answer "did the Queen get
*better*, or just more confident?" — Sortino separates downside from total vol, `smartSharpe`
penalises serial correlation, `cvar` measures the tail, `serenity` prices return quality against
drawdown, `maxUnderwaterDays` measures how long the book stays under water.

**Port shape:** pure Rust module `src/agent/stats.rs`, `f64` in / `f64` out (no money involved —
these are ratios and returns). The one subtlety: beebots' `combineEquity` **carries forward** a
bee's last equity on a day it has no snapshot, so a restart or a quiet day never fabricates a
portfolio crash. That behaviour must survive the port or the equity curve will lie.

**Effort:** ~250 LOC Rust + ~15 unit tests. Zero risk — new module, no existing call site changes.

---

### A2. `src/eval/haircut.ts` → deflated Sharpe

**beebots:** `src/eval/haircut.ts` (49 lines) — `normalCdf` (Abramowitz–Stegun 7.1.26),
`normalInv` (Acklam), `deflatedSharpe(sr, trials, t)` (Bailey & López de Prado 2014), with the
Lo (2002) Sharpe-estimator variance correction.

**Why it matters:** this is the statistical answer to "is this edge real or did I just try 20
things?". The Queen in autobees has a **strategy library of her own design** (the playbook) plus
23 worker channels and a quorum — she is, structurally, a multiple-testing machine. A Sharpe of
1.5 over 3 months of trying 20 configurations is not a Sharpe of 1.5. `deflatedSharpe` computes
the expected-maximum Sharpe under the null across N trials and returns the probability the
observed Sharpe survives. The trials count should be the number of playbook versions + channel
combinations tried.

**Port shape:** `src/agent/haircut.rs`, pure math, no deps. Fits A1's module.

**Effort:** ~80 LOC + ~6 tests. Self-contained.

---

### A3. `src/eval/scorecard.ts` + `baselines.ts` → the net-of-cost scorecard with baselines

**beebots:** `src/eval/scorecard.ts` (74 lines) + `src/eval/baselines.ts` (36 lines) + `src/eval/perstrategy.ts` (36 lines) + `src/eval/report.ts` (~90 lines).

`buildScorecard` returns: returnPct, annualisedVolPct, sharpe, sortino, maxDrawdownPct,
profitFactor, deflatedSharpe, winRate, expectancyUsd, turnover, **feeDragPct, fundingDragPct,
modelDragPct**, and `netEdgeVsBaselinePct` against three baselines:
- `flat` — 0%
- `btc_hold` — hold BTC across the window
- `equal_weight_basket` — mean of a bounded basket of archived coins

`baselines.ts` has a rule worth copying verbatim in spirit: **"never a partial-window return
presented as a full-window one"** — `windowCloses` returns `null` unless the archive covers
*both* ends of the window.

**Why it matters for autobees:** the live data shows the Queen has made 131 decisions, 4 closed
trades, and 3 calibration samples. There is currently **no way to answer "is the Queen better than
doing nothing?"** The `flat` baseline alone would be devastating and honest: 4 trades, and what
did they return versus 0%? And `modelDragPct` is autobees' own anti-goal made measurable — the
design says the Queen may cost $2/day; the scorecard says what that bought.

**Port shape:** `src/agent/scorecard.rs` + a `baselines.rs`. The baselines need a price archive —
which autobees does not have yet (see A8 / C1).

**Effort:** ~300 LOC + ~12 tests. The blocker is data, not code.

---

### A4. `src/market/validate.ts` → input validation for the market feed

**beebots:** `src/market/validate.ts` (53 lines) — `validTicker` (finite, >0, bid ≤ ask, spread ≥ 0,
vol ≥ 0), `validCandle` (OHLC consistent, `h ≥ max(o,c,l)`, `l ≤ min(o,c,h)`, vol ≥ 0),
`jumpAnomaly` (advisory: an absurd single-refresh move).

**autobees today:** `src/exchange/binance/parse.rs` parses the payload; `src/agent/tools.rs` hands
the numbers to the model with **no sanity gate**. A `bid > ask` or a candle with `high < close`
reaches the Queen as fact.

**Why it matters:** the Queen reasons over these numbers, and the `IMPLEMENTATION-STATUS.md`
already documents one case where a bad headline string corrupted 21 of 206 headlines (substring
matching). The market numbers have the same exposure and no equivalent guard.

**Port shape:** `src/market/validate.rs`, pure, `Option<Anomaly>` returns. Call it in
`parse.rs` or at the tool boundary. ~120 LOC + ~10 tests.

---

### A5. `src/market/plausibility.ts` → adversarial macro validation + source health

**beebots:** `src/market/plausibility.ts` (52 lines) — `HARD_BOUNDS` per field, then a |z| > 3
rejection once there are ≥ 10 samples, with a `price`/`fearGreed` carve-out for fields that
legitimately move; `sourceHealth` (decay 0.2 / recover 0.1) and `sourceSkip` (< 0.5).

**Why it matters:** autobees has **no macro feed at all** (grep: `fear_greed`/`dxy`/`dominance` →
NONE). The Queen trades 19-coin crypto perps off three channels — price structure, positioning,
news. There is no market-wide context, no regime, no "the whole market is risk-off" backdrop. The
beebots `market_block` gives the model breadth (up/down counts), regime mix, and heat
(funding_z, vol_z, oi1h).

**Port shape, two parts:**
1. `src/market/plausibility.rs` — the validator (port it even before there is macro data; it
   generalises to any numeric feed).
2. `src/market/macro.rs` — the feed itself: Fear & Greed API, CoinGecko global (BTC dominance,
   total mcap, mcap 24h change), Yahoo chart quotes (DXY, US10y, gold). `macro.ts` is ~200 lines
   with the parsers already written; the parsers are the hard part and they port directly.

---

### A6. `src/okx/kit/rate-limiter.ts` + `public-client.ts` → token-bucket rate limiter + retry/backoff

**beebots:** `src/okx/kit/rate-limiter.ts` (107 lines) — a **token-bucket** limiter with per-key
buckets, `capacity`/`refillPerSecond`, and a `maxWaitMs` ceiling that throws rather than waits
forever. `public-client.ts` builds on it with `RETRYABLE_OKX_CODES` and a bare-HTTP-429
recogniser.

**autobees today:** `src/exchange/binance/public.rs` has a per-request timeout (10 s) but **no
rate limiter and no retry**. `src/agent/workers.rs` fans out up to 4 concurrent workers, each of
which can call `market`/`indicators`/`funding`/`open_interest` — i.e. **4 concurrent REST calls
per coin, per cycle**, and the Queen can name several coins. Binance's weight limits are
per-endpoint and the current code has no accounting for them.

**Also relevant:** `src/exchange/binance/executor.rs:28` builds `reqwest::Client::new()` with
**no timeout at all** — the exact bug that was already found and fixed in `public.rs` (the
"worker died with a hole in the evidence" post-mortem). It is unfixed in the executor path.

**Port shape:** `src/exchange/rate_limit.rs` — a `tokio::sync::Semaphore`-per-bucket or a
`governor`-style token bucket. Do it in-repo rather than vendoring: the beebots version is
TypeScript, and the port target is `governor` (a Rust crate) or ~80 LOC of hand-rolled token
bucket. Also add the timeout to the executor client.

**Effort:** ~150 LOC + ~8 tests. Low risk, prevents a real class of failure.

---

### A7. `src/alerts.ts` → webhook alerts with dedupe

**beebots:** `src/alerts.ts` (31 lines) — POST a plain-text line to `ALERT_WEBHOOK_URL`
(works with ntfy.sh), **same text at most once per 10 minutes**, a bounded 20-entry ring for the
dashboard, and the text is redacted before it leaves.

**autobees today:** grep for `webhook`/`alert` in `src/` → **NONE**. The engine logs to
`data/logs/` and the dashboard polls, but nothing pages the owner. The `IMPLEMENTATION-STATUS.md`
records that the engine ran live for a day and produced zero trades; an alert on "engine alive but
no fill in N hours" would have surfaced that immediately.

**Port shape:** `src/alerts.rs`, ~60 LOC. Trivial.

---

### A8. `src/market/archive.ts` → the point-in-time market archive

**beebots:** `src/market/archive.ts` (714 lines) — an append-only JSONL archive of everything the
feed fetched: per-refresh `CoinStats` snapshots, sparse ticker change-logs, candles, news. It is
the substrate for replay, for the eval baselines, and for the branch-outcome labeller.

**autobees today:** `src/archive.rs` (121 lines) writes `market-{mode}/{kind}-YYYYMMDD.jsonl` —
but **only what the tools happen to call**. `src/agent/tools.rs` archives `candles`, `funding`,
`open-interest`, `instruments`, `news` — as *tool calls*, i.e. only for the coins the model
happened to ask about, and with no `CoinStats` snapshot, no ticker series, no confirmed-bar
semantics. `data/market-paper/candles-20261018.jsonl` shows the shape: raw candles only.

This is the single biggest **structural** gap, because three separate Tier-A items (A3
baselines, C1 walk-forward, C3 backtest labeller) all need a point-in-time archive, and autobees
cannot build one retrospectively from what it has written.

**Port shape:** `src/market/archive.rs` — an `ArchiveSnapshot` per coin per refresh (ticker +
derived stats + news reading), a sparse ticker change-log, candle storage, and a `loadSnapshots(ts_from, ts_to)`.
The key discipline from the beebots file: **every write is best-effort** — a disk failure logs and
moves on, it never breaks the refresh loop. And: **point-in-time fidelity** — a snapshot may only
contain data at or before its own `ts`, never a later bar.

**Effort:** ~400 LOC + ~12 tests. Medium effort, high value, and a **prerequisite** for A3/C1/C3.

---

## 2. Tier B — high value, changes behaviour, needs the owner's call

### B1. `src/market/regime.ts` → deterministic regime detection

**beebots:** `src/market/regime.ts` (26 lines) + `src/risk/leverage.ts` (53 lines) — seven
regimes (`TREND_UP`, `TREND_DOWN`, `RANGING`, `HIGH_VOL`, `LIQ_HUNT`, `NEWS`, `TRANSITIONAL`),
first-match-wins over news-z, liq-vol-z, liq-funding-z, ATR%, trend score, supertrend, and
trend-slice availability. Plus `REGIME_LEVERAGE_CAPS` per regime.

**autobees today:** **no regime concept at all.** The `regime` column in `src/db.rs:73` is
`queen_tool_stats` — a mode string ("paper"/"live"), not a market regime. The word "regime"
appears in `src/agent/validate.rs:144` only in a comment.

**Why it matters — and why it's a judgment call, not a clear win:**

The Queen is supposed to discover her own edge. But right now she has *no market context*: her
three channels are per-coin, and her `perception_snapshot` is literally
`"equity={} free_margin={} positions={} marks={:?}"` (`src/agent/loop.rs:1244-1253`). She cannot
tell a ranging market from a trending one. Every one of her 131 decisions ends with "no coin shows
two-channel agreement" — she is refusing to trade because two per-coin channels rarely agree, in
a market she cannot characterize.

A **regime classifier is descriptive, not prescriptive**: it tells the Queen "this is HIGH_VOL" so
she can decide what to do, exactly as `market_block` tells beebots' Jev "28 of 29 coins are above
their 1h EMA20, funding_z is +2.1". That is *information*, not a rule — so it does not violate the
L3 premise.

But `REGIME_LEVERAGE_CAPS` **is** prescriptive (it caps leverage per regime), and that would
violate design §7.4 ("no leverage ceiling"). So: **port the classifier, not the caps.**

**Port shape:** `src/market/regime.rs` — pure, `CoinStats → Regime`. Feed it into the worker's
state and into `perception_snapshot` so the Queen sees the backdrop. Do NOT wire it to a veto or
a leverage cap.

**Effort:** ~100 LOC + ~8 tests. Needs a `CoinStats` equivalent first (see B6).

---

### B2. `src/market/derived.ts` → derived per-coin signals

**beebots:** `src/market/derived.ts` (117 lines) — `volTrend` (recent vs older 1h volume),
`fundSlopeZ` (z of the funding-rate slope), `oiSlope1h` (OI change *acceleration*), `bookImbalance`
((bid−ask)/(bid+ask) over top N levels), `btcCorr1h` (coin-vs-BTC return correlation),
`extremePlacement` (how far mid sits from the 24h high/low **in ATR units**, and how old each
extreme is).

**autobees today:** the `positioning` channel asks the model for `oi_delta_sign`, and the
`IMPLEMENTATION-STATUS.md` records that **`oi_delta_sign` was 0 in 30 of 41 reported values**
("no prior OI sample available") — the worker had no history to diff against. This is precisely
the signal `oiSlope1h` computes, deterministically, from an OI history the feed should keep.

`extremePlacement` is even more interesting: beebots' `bounceGate` uses it to veto a short that
was already bouncing off a fresh 24h low. In autobees terms, this is **information the Queen
needs and currently cannot get** — `oi_delta_sign` and `funding_sign` are model-reported signs
from a single snapshot with no history, which is why the positioning channel so often cancels
itself out (the `sizing.rs` comment: *"The positioning channel's keys are added and the SIGN of
that sum is its vote"* — so `funding_sign: +1` with `oi_delta_sign: -1` nets to zero and the
channel abstains).

**Port shape:** `src/market/derived.rs` — pure functions over candles/OI history. Then either
(a) expose them as new tool outputs the workers read, or (b) compute them in code and put them in
the worker's `numbers` map. Option (b) is better: it replaces a model-guessed sign with a
code-computed fact, which is exactly the beebots design ("code decides, the model judges").

**Effort:** ~200 LOC + ~12 tests. Requires an OI history store (small).

---

### B3. `src/bees/performance.ts` → decayed, Laplace-smoothed performance memory

**beebots:** `src/bees/performance.ts` (128 lines) — per-strategy, per-regime: exponential decay
(half-life in days), Laplace smoothing `(dw+1)/(dw+dl+2)`, softmax share, edge, confidence;
`wilsonLower` for the gate; `perfSizeMult` (below the gate floor a weak strategy is sized down);
`isGated` (Wilson lower bound below the win-rate floor).

**autobees today:** `src/agent/metrics.rs` has `edge_attribution` — per-`EdgeClass` trade count
and mean P&L. That is a lifetime average with no decay and no sample-size awareness. With 4 closed
trades, `edge_attribution` is 4 numbers.

**Why it matters:** the Queen declares an `edge_class` on every intent (`src/agent/types.rs`), and
`edge_attribution` is the only consumer. This is the measurement half of her thesis: "this edge
class is where the money comes from". beebots' version adds the two things autobees most needs:
**decay** (an edge from 6 months ago is not today's edge) and **Wilson** (3 wins out of 4 is not
a 75% win rate).

**Port shape:** `src/agent/performance.rs` — decay-weighted per-edge-class (and optionally
per-coin) scoring. The `Wilson` half depends on A1.

**Effort:** ~180 LOC + ~10 tests.

---

### B4. `src/bees/position_management.ts` → TP ladder, time decay, funding-flip close

**beebots:** `src/bees/position_management.ts` (~90 lines) — five code-owned exits:
- `tpLadderAction` — TP1 → trim 50%, TP2 → trim 30%
- `fundingFlipAction` — a funding sign flip against the position closes it
- `adverseRegimeFlip` + `regimeScaleOutAction` — a hard adverse regime flip scales out 50%,
  **latched so a sticky regime cannot halve the position every tick**
- `timeDecayAction` — a class'd trade (SCALP/INTRADAY/SWING/POSITION) closes past its bar budget

Plus `src/bees/exits.ts` (45 lines) — `atrBreakevenTrail` (+1R → break-even),
`cascadingTimeStop` (a losing trade is cut at 2 min, a winning one gets the full day), and the
profit-lock rungs in `src/bees/common.ts:105-128`.

**autobees today:** `src/agent/guard.rs` (117 lines) does exactly two things: close on stop
breach, and optionally close on take-profit (`with_take_profit`, off by default — *"the runtime
leaves take profit to the Queen's decision"*). There is **no trim ladder, no time decay, no
funding-flip close, no profit lock, no break-even ratchet.**

**Why it matters — and the tension.** These are exactly the "code owns the exit mechanics" rules.
The design says the Queen owns entry/exit. But autobees' `IMPLEMENTATION-STATUS.md` says under
Honest limits: *"**Position-management heuristics from beebots are not ported; the Queen owns
entry/exit.**"* — and that was written as a *limitation*, not a decision.

The specific mechanical gap: **the Queen sets a static `stop_px` and it never ratchets.** In
beebots the stop ratchets every tick (profit-lock rungs at +1%/+2% keeping 50%/75%). In autobees,
a position that runs to +3% and comes back to entry closes at a loss, when it should be at
break-even or better. The Queen *can* return a `hold` action with a new `stop_px` (the SYSTEM
prompt says so), but she has to be awake and correct to do it. A code-owned ratchet does it
deterministically while she sleeps.

**This is a genuine design decision, not a port.** The three options, in order of how much
autobees' premise is preserved:
1. **Profit-lock ratchet only** (code-owned, tighten-only, never loosens) — smallest change, pure
   risk reduction, no new exits the Queen didn't ask for.
2. **Time decay** — code closes a stale position. Changes behaviour meaningfully.
3. **TP ladder / funding-flip close** — code *initiates* closes. Most intrusive; arguably
   re-imposes L1.

**Effort:** option 1 ~100 LOC; full set ~350 LOC + ~12 tests.

---

### B5. `src/bees/calibrate.ts` → bucketed calibration + drift alerts

**beebots:** `src/bees/calibrate.ts` (~90 lines) — `BUCKETS` (0.5–0.6 … 0.9–1.0), per-bucket
`n`/`wins`/`winRate`/`wilsonLower`/`wilsonUpper`, the mean Brier, and `driftAlerts` — which fires
**only when the whole 95% interval sits below the floor** (the *upper* bound, not the raw rate),
so a small noisy sample cannot fire it.

**autobees today:** `src/agent/metrics.rs::brier` + `queen_calibration` rows + a
`calibration` f64 on the snapshot. The `IMPLEMENTATION-STATUS.md` documents a *related* bug they
already fixed: `COALESCE(AVG(brier), 0)` reported 0 for an empty table, *"which is also a perfect
Brier score"*. So the lesson — *an empty metric is not a good metric* — is already learned. The
bucketed version generalises it: **an average Brier of 0.4 over 3 samples is noise**, and
per-bucket Wilson bounds say which buckets are actually miscalibrated.

**Port shape:** extend `src/agent/metrics.rs` with `Calibration { n, brier, by_bucket, drift_alerts }`.
Depends on A1's Wilson.

**Effort:** ~120 LOC + ~8 tests. Direct answer to the design's stated #1 anti-goal.

---

### B6. The `CoinStats` gap → a structured market-state struct

**beebots:** `src/market/types.ts` — `CoinStats` carries ~40 fields: rsi14, pctB, bbWidthPct,
bbMid, atr14Pct, macdHistPct, rsi1h, rsi4h, supertrendDir, psar, tdCount, fisher, adx, stochK/D,
vwap, obv, cci, ichimoku, keltner, ret1hPct, ret24hPct, ret7dPct, volZ, fundingPct, fundingZ,
oiUsd, oiChg1hPct, newsZ, sentiment, bookImbalance, fundSlopeZ, oiChgSlope1h, ret8hPct, …

**autobees today:** `src/market/indicators.rs` (71 lines) has exactly **four** indicators: `sma`,
`ema`, `rsi`, `atr`. The `Indicators` tool returns `sma20, ema20, rsi14, atr14` — four numbers for
the whole market. The Queen reasons about a coin from four numbers and an 80-candle window.

**The port:** beebots' `src/market/indicators.ts` (23 exported functions) is the reference:
`macd`, `bollinger`, `donchianEnsemble`, `trendStats`, `supertrend` (+`supertrendPriorDir`),
`psar`, `tdSequential`, `fisherTransform`, `adx`, `stochastic`, `vwap`, `obv`, `cci`, `ichimoku`,
`keltner`, `zScore`, `realisedVolPct`, `pctChange`.

**But — and this is important — the indicators are the *easy* part.** In autobees the model
already has the `Indicators` tool and could compute anything from the raw candles. The real
problem is that the model is *asked* to derive its own readings from 4 pre-computed numbers
(`trend`, `setup` in the price-structure channel prompt) instead of from a rich, code-computed
state. That is why `IMPLEMENTATION-STATUS.md` records a whole day of judgement repairs around
"the reading and the vote" — the price-structure channel reporting `trend` when the Queen wanted
`setup`, and the judge being asked to arbitrate between them (and then that arbitration being
*removed* on 2026-10-21 because the two questions disagreed with the worker's own numbers 5/19
times).

**The port that actually matters:** a `CoinStats`-equivalent struct, code-computed, fed to the
workers as `numbers` — so the model *judges* rather than *derives*. This is the beebots division
of labour exactly: "code decides, the model judges". It directly targets the failure mode
autobees' own status doc has been fighting for three days.

**Port shape:** `src/market/stats.rs` — a `CoinStats { … }` struct + `compute_stats()` over
candles/ticker/funding/OI. Then extend the `Indicators` tool to return the derived block, and
extend the channel prompts to reference it. The `Indicators` tool currently hard-codes
`candles(&coin, tf, 80)` — beebots' `computeStats` needs ~200 bars for warm-up (Ichimoku needs
~78, `extremePlacement` needs a 24h window = 96).

**Effort:** ~500 LOC (indicators + struct) + ~30 tests, plus a prompt/tool change. **This is the
highest-leverage port in the whole list** — see §5.

---

### B7. `src/okx` / `src/exchange/okx` → a second venue

**beebots:** a full OKX EEA adapter (`src/exchange/okx/adapter.ts`), the vendored Agent Trade Kit
(`src/okx/kit/`), a separate executor, and a per-bee credentials model.

**autobees:** design §5.1 says *"**One venue: Binance USDⓈ-M perpetual futures.**"* and §3 says
*"No OKX path in v1. The beebots adapter stays in the tree as reference, unused."*

**Verdict: do not port.** The venue seam (`MarketApi` / `Executor` / `VenueView`) is already in
place; a second venue is an adapter when wanted, not a port. It also breaks the isolation
guarantee (one queen, one account, one set of brackets).

---

### B8. `src/bees/library/*` → the 23-strategy ATLAS library

**beebots:** `src/bees/library/` — 23 strategies, 1,882 LOC: `supertrend`, `psar`, `ott`,
`fisher_rsi`, `macd_trend`, `universal_macd`, `mtf_rsi`, `band_rev`, `box_ranger`,
`double_seven`, `grid_trading`, `heracles`, `hlhb`, `power_tower`, `range_fade`,
`reinforced_quickie`, `sneaky_pivot`, `swing_high_to_sky`, `td_seq`, `trend_rider`,
`volatility_system`, `vpor`, `adaptive`.

**autobees:** design §3 — *"beebots' bee logic is not ported... the Queen starts from an empty
playbook and earns her own rules."*

**Verdict: do not port.** This is the L1 menu, in its purest form: each strategy builds a menu
(`libraryHoldClose`, `libraryHeldMenu`, `libraryFlipClose`) and the model picks a label. Porting
it would replace the Queen's own thesis with a fixed strategy set — the exact opposite of the
experiment. **This is the clearest "do not port" in the whole codebase.**

The one exception worth naming: `src/bees/library/common.ts::tierTiebreak` re-ranks the universe
so a coin whose Binance bracket tier caps its leverage falls behind equally-liquid peers. That
is a *venue* fact, not a strategy. It belongs in B6's `CoinStats`/universe work, not in a strategy
library.

---

### B9. `src/risk/*` → cooldown, correlation, drawdown sentinel, cost model, Kelly, streak

**beebots:** `src/risk/cooldown.ts` (142), `correlation.ts` (160), `drawdown.ts` (21),
`sentinel.ts` (45), `cost.ts` (31), `src/bees/kelly.ts` (34), `streak.ts` (42), `src/bees/weights.ts` (15).

**autobees:** none of these exist (grep: `cooldown` → NONE, `kelly` → NONE, `loss_streak` → NONE).

**Verdict, per item:**

| beebots module | port? | why |
|---|---|---|
| `cost.ts` `roundTripBp` | **yes, small** | The Queen's `size_usd` is a notional with no cost awareness. A $100 trade paying 10bp in fees + 10bp of spread is a 0.2% round trip against a typical edge. The Queen has **no way to see this today** — `src/agent/tools.rs` returns cost nowhere. This is a *fact the model needs*, not a veto. |
| `kelly.ts` | **maybe** | Sortino/Calmar-derived size multiplier, clamped [0.8, 1.5], inert below 10 trades. Purely a size modifier the Queen could be *shown* rather than have applied. Depends on A1. |
| `streak.ts` | **no** | Anti-martingale raises size after 5 wins. That is an L1 rule the design explicitly rejected (§7.4: "no notional ceiling"). |
| `cooldown.ts` | **no** | Shelve a symbol after 2 losses; raise the conviction bar after losses. L1 gate. Also designed around 3 separate seats, not one Queen. |
| `correlation.ts` | **reconsider** | It guards a *hive* of 3 bees stacking correlated bets. The Queen is one account — but the Queen **can** open many positions (§6: *"queen-bee can open as many as it need but with calculation"*), and she holds *no* cross-position risk cap. A same-coin concentration check (already partly present: `RejectReason::OpposingSide`) and a BTC-correlation cap would be new **code-owned risk the Queen does not have**. This is the one risk item worth raising with the owner, because §7.4 explicitly says *"The Queen may risk the account; that is the experiment."* |
| `drawdown.ts` / `sentinel.ts` | **no** | A daily loss stop and an equity floor that retires the account. Directly contradicts §7.4 ("no daily stop"). |
| `weights.ts` | **maybe** | Per-regime size multipliers from an edge score. B3 + B1 would supply the input. But it *raises* size, so it is L1-ish. Better exposed as a *fact* in the Queen's state than applied. |

---

## 3. Tier C — the learning loop (this is where autobees is thinnest)

autobees' evolution (`src/agent/evolution.rs`, 317 LOC) does: propose → shadow replay → compare
PnL/drawdown → promote. The `IMPLEMENTATION-STATUS.md` is honest that *"a full automatic
propose→shadow→promote cycle still needs a model-authored body"* and that *"the promotion gate
could only ever promote a candidate that never traded."*

beebots has a **much more developed** learning stack that autobees has no equivalent of:

### C1. `src/eval/walkforward.ts` → observational walk-forward

`folds(from, to, k)` (expanding training prefix, k test windows) and `walkForward(trades, roster,
opts, from, to, k)` — for each fold, score on the training prefix, then compare the **test-window
trades the gate would ALLOW against those it would GATE OUT**, in both win rate and net USD.

The framing is the point: it does not ask "is the strategy good?" (a question with no sample
size) but *"does the gate I already have pick better than the trades it refused?"* That is
answerable on a small sample and it is exactly the question a self-evolving agent needs.

**Port shape:** `src/agent/walkforward.rs`, pure, over the `queen_trades` table. Depends on A1
(baselines/stat) and B3 (per-edge-class scoring). ~150 LOC.

**Effort:** medium. **Value: high** — this is the measurement that tells the Queen whether her
own evolution loop is working. Right now `promote()` compares expectancy and drawdown of two
replay books, which is a *shadow* comparison; walk-forward compares the *gate* against reality.

---

### C2. `src/eval/outcomes.ts` + `src/bees/tunables.ts` + `tune_candidates.ts` + `tuner.ts` → the auto-tuner

**beebots, four files:**
- `outcomes.ts` (100 lines) — builds a **hashed** evidence dataset: per-strategy×regime
  win-rate/expectancy, a **veto histogram** (which gate refused what, how often),
  calibration, premortem fractions, weak-conviction breakdown, and a **concentration metric**
  (`topTradeShare`, `top3Share`, `effectiveN` = 1/HHI) with `MIN_EFFECTIVE_TRADES = 12`.
  *The concentration metric is the sharpest idea in the whole beebots codebase:* "21 trades where
  four outsized positions supplied 41% of all absolute P&L, giving effectiveN ≈ 11" — below that,
  auto-tuning is unsafe.
- `tunables.ts` (60 lines) — a declarative registry of tunable config leaves with `lo`/`hi`/
  `maxStep` per key. **Code owns the bounds. The config-owned caps (`risk.maxLeverage`,
  `risk.dailyLossStopPct`) are deliberately NOT tunable.** `clampTunable` also clamps to
  `[from−maxStep, from+maxStep]`, so one adjustment can never move a knob far.
- `tune_candidates.ts` (50 lines) — **code, never the model, computes the bounded candidate**, from
  code-owned heuristics (e.g. "50 share-floor vetoes in window → lower the floor by one step",
  but *only if* median expectancy ≥ 0).
- `tuner.ts` (60 lines) — the model confirms or rejects each candidate, and
  `validateProposals` re-clamps, drops unknown keys, and drops risk-category keys unless
  explicitly allowed.

**autobees today:** `src/agent/evolution.rs` rewrites **the playbook** (natural language the
Queen reads). It has no notion of a numeric knob, no veto histogram, no concentration guard, and
no owner-ack tier. Its `promote()` compares two *replayed* books.

**The port** is not "port the tuner". It is: **give the Queen a small set of numeric knobs she
can propose changing, with code-owned bounds and an owner-ack tier for the risky ones.** The
playbook is prose; a knob is a number with a clamp. The `tunables.ts` discipline — code owns
`lo`/`hi`/`maxStep`, the model can only pick within them, and the clamp is re-applied after the
model speaks — maps perfectly onto autobees' existing `promote()` gate.

**Port shape:** `src/agent/tunables.rs` (registry + clamp) + `src/agent/outcomes.rs` (the hashed
dataset + concentration). Then wire the Queen's `propose_playbook` to also propose knob changes,
and `promote()` to validate them.

**Effort:** ~350 LOC + ~15 tests. **Value: very high** — it converts the playbook from prose-only
evolution into measurable evolution, and it gives the Queen a *safe* way to change numbers
instead of rewriting her own rules.

---

### C3. `src/research/laya/rollout.ts` → the branch-outcome labeller

**beebots:** 706 lines in `rollout.ts` + `tape.ts` (96) + `capture.ts` (542). The idea:
for one captured decision, evaluate **every legal menu branch** over a fixed horizon and emit a
supervised label — never a hard label from the action the bot happened to take, and never by
dropping an option. The simulator replays the *same code-owned exits* the live bot runs
(`profitLockStopNet`, `tpLadderAction`, `fundingFlipAction`, `regimeScaleOutAction`,
`timeDecayAction`) plus funding debits, taker fees, and terminal mark-to-market.

**autobees:** there is no equivalent. The Queen has 4 closed trades and 3 calibration samples.
There is no way to learn from a decision she *didn't* take.

**Port shape, adapted:** the Queen has no menu — but she has *actions*. The adapted version:
for each recorded decision, take the action she took, plus the actions she did not take (which
are recoverable from the same state), and score each against the forward tape. Requires:
- the market archive (A8),
- a point-in-time tape builder (`tape.ts` is the direct model: forward mark/quote series per
  symbol from the archive, starting at the decision, never after),
- the code-owned exit functions (B4 — so the labeller scores against the *same* exits the live
  engine runs).

**This is the highest-ceiling item in the list.** It is the difference between "the Queen trades
and learns from 4 closed trades" and "the Queen learns from every decision it makes". But it is
also the largest single port (≈1,300 LOC of beebots code, adapted) and it depends on A8 + B4.

**Effort:** large. **Value: highest, long term.**

---

### C4. `src/bees/postmortem.ts` → the deterministic death report

Pure facts for the dashboard and the model's own prompt: start/final/peak equity, max drawdown,
realised/fees/funding/model-spend, decision and order counts, **by strategy**, **worst
regime×strategy cells**, **by coin**, and a `cause` classification: `single_loss` (one trade
≥ 50% of the drawdown) vs `bleed`.

**autobees:** `src/agent/metrics.rs::edge_attribution` is the seed of this. The post-mortem is
the same idea with more axes.

**Port shape:** `src/agent/postmortem.rs`. Direct fit with the `queen_trades` table. ~150 LOC.

---

### C5. `src/bees/memory.ts` → the memory block in the Queen's state

**beebots:** `memoryBlock` builds the state the model sees: recent trades (newest first), today's
W/L line, and — the good part — **one line per distinct veto reason**, deduplicated by
*label + normalized reason* (digits replaced with `N`, because "weak_conviction/cooldown" embeds
per-tick numbers that change every minute and would defeat the dedup), with a set of
`EXCLUDED_VETO_TOKENS` (stop, time_stop, trade_cap, fee_budget, loss_stop, retired,
jev_daily_cap, jev_unreachable, stale_market_data) that are **never** treated as entry-gate
memories — they are policy events, not learnings.

**autobees:** the Queen has `context_pack` (playbook, theses, journal, calibration) and the
`History`/`Calibration` tools. She has **no memory of what the code refused to let her do**, and
no structured recent-trade memory.

**Why it matters here:** autobees' journal already records `code_veto` rows (a fix from
2026-10-20). The Queen can read the journal via the `History` tool, but she has to *know* to ask,
and the raw rows are not shaped as "you wanted to do X and the code said no because Y".
beebots' shape answers exactly the question the Queen should ask: *"what have I been trying that
doesn't work?"*

**Port shape:** `src/agent/memory_block.rs` — build the memory block, inject it into the system
prompt (or expose it as a tool). Depends on the veto-reason taxonomy.

**Effort:** ~120 LOC + ~8 tests.

---

## 4. Tier D — infrastructure worth porting

| beebots source | what | autobees gap |
|---|---|---|
| `src/exchange/binance/ws.ts` (279) | Binance WS ticker + book + mark streams, with a stale-quote cache and reconnect counter | autobees polls REST per call. `src/exchange/binance/public.rs` has no WS. At 19 coins × 4 channels, REST-per-call is slow and rate-limit-heavy. |
| `src/exchange/binance/fingerprint.ts` (49) | Account-identity heuristic: two API keys seeing the same balance + positions are the same account | not present. A safety check before going live with a wrong key set. |
| `src/exchange/binance/brackets.ts` (48) + `symbols.ts` (77) | leverage-bracket tiering, symbol filters | `src/exchange/binance/venue.rs` has brackets; check whether the *tier* logic (`maxNotionalAtMark`) matches. |
| `src/ai/laya_calibration.ts` (57) | **Temperature scaling** — `p' = p^(1/T) / Σ p^(1/T)`, fitted per (question type, option-count bucket) | autobees reads raw probabilities from the judge. `sizing.rs` thresholds on raw `f64` confidence. Temperature scaling is the cheapest calibration improvement available and it applies *before* the threshold. |
| `src/ai/laya_health.ts` (117) | `/health` gate: is the checkpoint resident, is it on CUDA, how many CPU fallbacks | not present. `HttpJudge` in `src/agent/perception.rs` has a timeout but no health gate. A CPU-fallback checkpoint answers slower and worse, silently. |
| `src/ai/laya_policy.ts` (124) | Serving policy with a pinned weights hash + fitted temperature map, and a **max-ECE refusal** | not present. |
| `src/ai/fallback.ts` (66) | A typed fallback brain: if the primary returns `reason: "error"`, retry the same question on a fallback | not present. autobees has one provider. |
| `src/ai/verify.ts` + `decompose.ts` (103) | Rule decomposition: split a strategy into clauses, one Noul per clause, so "does this break any rule" becomes N specific questions | not present, but the Queen writes her own playbook — this is the mechanism for *auditing* her rules. Related to C2. |
| `src/ai/confidence.ts` (73) + `confluence.ts` (53) | Composite confidence over 3 weighted dimensions; multi-timeframe confluence across 15m/1h/4h | The Queen *is* the confidence. But **timeframe confluence** is a real gap: she reads one `tf` at a time via the `Indicators` tool (default 15m). |
| `src/market/limit.ts` (53) | `mapLimit` (bounded concurrency), `Latch` (single-flight with a generation token), `withTimeout` | autobees has `join_chunk` (max 4) and `tokio::time::timeout`. The `Latch` generation-token pattern is worth having for the shadow window (a late completion of a superseded run must not release a newer run's latch) — the shadow window is currently in-memory only. |
| `src/market/universe.ts` (62) | `gateUniverse` — live, perp-only, not TEST*, crypto unless allowed, volume gate, spread gate, ranked by volume, deduped by coin | See the box below — the `Universe` tool **had** a live bug (it truncated by exchangeInfo order, not volume; fixed 2026-10-24) *and* still has no spread gate. |
| `src/okx/kit/errors.ts` (81) | Typed error taxonomy: `RateLimitError`, `OkxApiError`, `NetworkError`, `ConfigError` with a `suggestion` | autobees has one `ExchangeError::Other(String)`. Typed errors let the loop *react* (back off on rate limit, retry on network, refuse on config) instead of string-matching. |
| `src/alerts.ts` | (see A7) | |
| `src/redact.ts` (132) | Strips keys/IPs/emails from everything emitted | autobees has `src/redact.rs` (104). **Port the beebots test suite** — `test/redact.test.ts` — as a Rust test. Redaction regressions are silent. |
| `src/control.ts` (107) | Owner control surface: bench / resume / flatten-all, behind a password, with method checks (GET for status, POST for writes) | not present. autobees' server is read-only with 3 routes. `AGENT_MAX_POSITIONS` is the only operational cap. An owner "flatten all" and "pause" would be a safety valve. |

### The `Universe` tool bug (fixed 2026-10-24)

> The ranking half of this is fixed: the tool now calls `runtime::top_by_volume`
> on `market.quote_volumes()` before applying `AGENT_UNIVERSE_MAX`, with the
> exchangeInfo order kept only as the fallback when a provider returns no
> volumes. Covered by `tests/tools.rs::universe_ranks_by_quote_volume`.
> The spread gate described below is still missing.

Before the fix, `src/agent/tools.rs:396-412` read:

```rust
let mut instruments = market.instruments().await…;
instruments.retain(|instrument| is_usdt_pair(&instrument.symbol));
if ctx.universe_max > 0 {
    instruments.truncate(ctx.universe_max);   // ← exchangeInfo order, NOT volume
}
```

`truncate` cuts the **first N instruments in Binance's `exchangeInfo` response order**, which is
alphabetical-ish by symbol, not ranked by 24h volume. So `AGENT_UNIVERSE_MAX=20` gives the Queen
roughly the first 20 USDT symbols alphabetically — a set that changes as Binance lists new
symbols, and is not the liquid set.

The rank-by-volume helper already exists and is already used for the watchlist:
`runtime::top_by_volume(&instruments, &volumes, cfg.agent_watchlist_max)`
(`src/agent/runtime.rs:190-207`, and `main.rs:88-96` for the watchlist auto-fill). The `Universe`
**tool** just never calls it.

beebots' `gateUniverse` does it properly: filter → volume gate → spread gate → **sort by 24h
volume descending** → cap. Plus `topGatedCoins` for coin-level dedup (`BTCUSDT`/`BTCUSDC` should
not consume two slots).

**Fix:** rank by `market.quote_volumes()` before truncating, and add the spread gate. This is
~20 lines and it directly affects which coins the Queen can consider.

---

## 5. The port that matters most: B6 (code-computed `CoinStats`)

Every other item on this list is additive. B6 is different, because it changes *what the Queen
is reasoning over*, and the evidence for that is autobees' own incident log.

Read `docs/IMPLEMENTATION-STATUS.md` chronologically and the pattern is unmistakable. The engine
has spent three days in a loop:

1. The Queen wanted to read a coin's setup; the price-structure channel reported `trend` (a
   *direction*) and the Queen read it as a *setup*. → "The reading."
2. The judge was asked to arbitrate between `trend` and `setup`. The judge agreed with the
   worker's own numbers on 14 of 19 cases, and **all 5 disagreements were coins the worker had
   never analysed**. → "How the reading is chosen."
3. The reversion Noul was then **removed** because *"a judgement that picked the key was picking
   the rule."*

The root cause is visible in `src/agent/channels.rs`: the price-structure worker is handed the
`Indicators` tool, which returns **four numbers** (`sma20, ema20, rsi14, atr14`), and is asked
to produce a signed `trend` and a signed `setup` from them. It has 80 candles and 4 indicators,
and it must *derive* structure from them. The Queen then re-derives from the worker's two signs.
Three derivations deep, each lossy.

beebots never has this problem, because it computes everything and asks the model only to
*judge*: `computeStats` produces ~40 fields including `supertrendDir`, `supertrendPrevDir`,
`atr14Pct`, `pctB`, `bbWidthPct`, `rsi1h`, `rsi4h`, `fundingZ`, `volZ`, `oiChg1hPct`,
`ret8hPct`, `extremePlacement` — and the model reads them.

**So the highest-leverage port is: compute the market state in code, and let the model judge it.**

Concretely:
- `src/market/stats.rs` — `CoinStats` + `compute_stats(candles, ticker, funding, oi)` (B6)
- extend `src/market/indicators.rs` with beebots' 19 missing indicators (B6)
- extend the `Indicators` tool to return the whole derived block, and give it enough history
  (200 bars, not 80) (B6)
- rewrite the three channel prompts to *read* the derived fields rather than *derive* signs (B6)
- then the `trend`/`setup` ambiguity, the judge's arbitration, and the removed Noul all become
  moot — there is one source of truth for the numbers and the model only supplies a judgement

This is also the *cheapest* path to a stronger Queen: it does not add rules, it removes
derivations. It is consistent with the L3 premise because the Queen still decides, judges, sizes
and stops — she just stops re-deriving arithmetic the code should do.

The second-order effect: `sizing.rs`'s `evidence_report` becomes much sharper. Today
`funding_sign` and `oi_delta_sign` are model-reported signs from a single snapshot, so the
positioning channel frequently abstains (its two keys sum to zero). With `fundSlopeZ` and
`oiSlope1h` computed in code, the positioning channel has a *real* signal to report — and the
`z`-scored version is comparable across coins, which a raw sign is not.

---

## 6. What not to port (and why)

| beebots | autobees reason |
|---|---|
| `src/bees/` — the 3-bee brains, the strategy library, the menus, `chooser.ts` | L1. Design §3 excludes it explicitly. Porting it replaces the Queen's thesis with a fixed menu. |
| `src/risk.ts` — the 602-line veto/shrink/force layer | Design §7.4: *"No notional ceiling, no leverage ceiling, no daily stop, no confidence gate, no forced entry."* |
| `src/risk/cooldown.ts`, `drawdown.ts`, `sentinel.ts`, `streak.ts` | Same — L1 discipline. |
| `src/okx/*`, `src/exchange/okx/*` | Design §5.1: one venue. The seam is already there for later. |
| `src/setup.ts` (434) + `src/openai.ts` (340) | First-run wizard with AI-designed bees. autobees has one Queen, no setup. |
| `src/bees/succession.ts`, `beekeeper.ts` | Bee death/replacement. The Queen doesn't die and get replaced. |
| `src/bees/design.ts` | Same as above. |
| `src/ai/laya_labels.ts` (50) | Adopted as an idea, not as a port: the closed, described label table lives in `src/agent/labels.rs` (ADR 0008). beebots' 74-label menu map is **not** ported — it presumes keeping `laya-beebots-futures`, which ADR 0007 leaves as the owner's checkpoint decision. |
| `src/bees/import_lessons.ts` (69) | Imports lessons from a dry DB into a live DB. autobees has one mode per DB; the archive already covers it. |
| `src/pipeline/resume.ts` (30) | Layer-resume for a multi-stage pipeline. autobees's loop is a single cycle. |
| `src/research/laya/{capture,backfill,export,capture_brain,capture_run}.ts` | The *instrumentation* for the labeller (C3). Only worth building if C3 is built. |
| `src/eval/cache.ts` | Eval result cache. Minor. |

---

## 7. Recommended order

Ordered by (value × confidence) / effort, with dependencies respected.

**Sprint 0 — measurement (no behaviour change, no dependencies).**
A1 stats · A2 haircut · B5 calibration buckets · B3 performance memory · C4 post-mortem

Five new pure modules, ~800 LOC, ~50 tests. This is the foundation everything else measures
against, and it directly serves the design's #1 anti-goal (confidence inflation). It also gives
the dashboard real numbers: right now the board shows a Brier and a trade count, and nothing
else.

**Sprint 1 — market data quality (depends on nothing, unblocks Sprint 3).**
A4 validate · A5 plausibility + macro feed · B1 regime (classifier only) · **D: fix the
`Universe` tool to rank by volume + add the spread gate** · D: `CoinStats` skeleton

**Sprint 2 — the Queen sees more (depends on Sprint 1).**
B6 `CoinStats` + the 19 indicators + the extended `Indicators` tool + rewritten channel prompts
· B2 derived signals (`oiSlope1h`, `fundSlopeZ`, `extremePlacement`, `bookImbalance`) ·
D: `laya_calibration` temperature scaling · D: `laya_health` gate

**Sprint 3 — the market remembers (depends on Sprint 1).**
A8 market archive (point-in-time) · A3 scorecard + baselines · C1 walk-forward

**Sprint 4 — the Queen learns (depends on Sprints 0 and 3).**
C2 tunables + outcomes dataset + concentration guard · C5 memory block

**Sprint 5 — positions are managed (needs the owner's call on B4's scope).**
B4 profit-lock ratchet (safe) → time decay → TP ladder / funding-flip close (intrusive)

**Sprint 6 — infrastructure.**
A6 rate limiter + retry + executor timeout · A7 alerts · D: WS feed · D: typed exchange errors ·
D: owner control surface · D: redact test suite

**Sprint 7 — the long road.**
C3 branch-outcome labeller (depends on A8 + B4)

---

## 8. Two questions for the owner

These are the only two places where the analysis cannot decide for itself.

**Q1 — how much code-owned discipline does the Queen get?** The design says §7.4 "the Queen may
risk the account; that is the experiment." But `IMPLEMENTATION-STATUS.md` lists "no daily stop"
and "no position-management heuristics" under *Honest limits*, and the Queen currently has no
cost model, no position-count-independent risk cap, and a stop that never ratchets. Three
options, in increasing order of intrusion:
- (a) **information only** — the Queen is *shown* round-trip cost, drawdown, and her open-position
  risk, and decides. Preserves the experiment completely.
- (b) **tighten-only ratchets** — code may move a stop *up*, never down, and never initiate a
  close. Pure risk reduction, no new exits.
- (c) **code-owned exits** — the full beebots `position_management.ts` set. Re-imports L1.

I'd recommend (a) plus (b): it keeps the experiment and removes the "stop never ratchets"
gap, which is a bug rather than a philosophy.

**Q2 — is the Queen meant to trade, or to be shown?** The live record is 131 decisions, 4 closed
trades, 3 calibration samples, and a near-universal "no coin shows two-channel agreement".
Two readings: (i) the market genuinely has no two-channel agreement, and the Queen is correctly
selective; or (ii) the channels are starved (4 indicators, single-snapshot funding/OI, one
`tf` at a time) so agreement is structurally rare. Sprint 2 (B6/B2) is a direct test of (ii).
The `oi_delta_sign: 0 in 30 of 41` measurement in `IMPLEMENTATION-STATUS.md` is already evidence
for (ii) — the positioning channel was *unable to speak*, not bearish.

I'd want the answer to this before Sprint 3, because the walk-forward and scorecard are only
meaningful once the Queen is trading a non-trivial number of trades.
