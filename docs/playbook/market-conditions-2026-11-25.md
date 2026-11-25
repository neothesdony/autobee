# Market conditions — 2026-11-25

Snapshot taken 2026-11-25 10:35:47–10:38:22 UTC from Binance spot and USD-M futures REST, alternative.me, CoinGecko, and the live `data/autobees.sqlite` book. Every reading below is either a venue API response or arithmetic over one; the single exception is spot-BTC ETF flow, which could not be retrieved today and is labelled as reporting with the date it was verified.

**Bottom line.** The tape is the same bear trend as the v26 snapshot, one leg lower and one notch more volatile. All six coins trade below their 1h EMA20, 1h EMA50 and 1h EMA200, and 10.1–22.2% below their daily EMA20; 1h regime is bearish on 6/6 (yesterday 5/6, ZEC the exception), the 5m pair has flipped from up-on-6/6 to down-on-6/6, and every 5m cross is 13–40 bars stale, so no card qualifies and the engine is correctly flat. v26's structural assumptions hold — the 1h regime line is doing its job and nothing is triggering. What changed is the cost gate's behaviour: 2×ATR(5m) widened from 0.22–0.99% to 0.46–0.93%, so the 0.5% floor now admits five of six coins instead of two. That is a 0.30R cost gate doing exactly what a cost gate does when stops widen. What it is *not* is enforced — `validate.rs` still refuses only a stop inside 15bp — and it is denominated in a fee number that the next change to the cost model will invalidate.

---

## What changed since 2026-11-24 22:54 UTC

Method note, because it affects every delta: the v26 snapshot's readings (RSI, ATR, lower-lows) cannot be reproduced exactly from completed bars. Recomputing the same timestamp on `completed_bars` (the cut the engine's own tools use) gives 1h lower-lows = 0 on all six (the record says 1), RSI 3–11 points lower on all six (BTC 44.1 vs 47.4), and 2×ATR(5m) 10–12% different in both directions (BTC 0.218% vs 0.248%). The most likely cause is that the 22:54 snapshot read the venue's returned window *including* the in-progress 22:00 bar. So the table below uses my recomputation at 22:54 for the "then" column (one code path, one definition, both ends) and quotes the record's own figures in the note where they differ materially. That difference is itself a finding: the snapshot and the card can disagree by enough to move a coin across the 0.5% floor.

| metric | 2026-11-24 22:54 (recomputed, completed bars) | 2026-11-25 10:38 | delta | source |
|---|---|---|---|---|
| BTC spot | $59,894 (21:00 bar close; record says $60,015 live) | **$58,990** | **−1.51%** vs record, −1.35% vs recompute | [B1] [K1] |
| ETH spot | $1,680.53 | **$1,645.80** | −2.07% | [B2] [K2] |
| SOL spot | $69.44 | **$67.80** | −2.36% | [B3] [K3] |
| XRP spot | $0.9230 | **$0.9136** | −1.02% | [B4] [K4] |
| ZEC spot | $731.36 | **$727.88** | −0.48% | [B5] [K5] |
| HYPE spot | $60.18 | **$58.01** | −3.61% | [B6] [K6] |
| 1h regime (close vs EMA20 + slope) | 5/6 bear, ZEC bull (record) | **6/6 bear** | one coin flipped bearish | [C] |
| 5m EMA10/EMA30 pair | up on **6/6** | down on **6/6** | full flip | [C] |
| 5m cross age (bars) | 17 / 17 / 19 / 19 / 25 / 5 | **13 / 39 / 40 / 14 / 38 / 37** | stale on all six | [C] |
| 1m cross age (bars) | 51 / 93 / 52 / 62 / 26 / 21 (record) | **15 / 38 / 38 / 14 / 3 / 6** | two fresh (ZEC 3, HYPE 6) | [C] |
| 1h lower-lows run | 0 on all six (record: 1) | **0 / 1 / 3 / 1 / 1 / 1** | SOL crosses the ≥2 veto | [C] |
| 1h RSI(14) | 44.1 / 42.4 / 30.3 / 36.1 / 31.6 / 15.9 | **40.5 / 35.7 / 37.4 / 48.5 / 55.4 / 30.4** | **down** 3.6 (BTC) and 6.7 (ETH); **up** 7.1 (SOL), 12.4 (XRP), 14.5 (HYPE), 23.8 (ZEC) | [C] |
| 2×ATR(14) on 5m | 0.218 / 0.280 / 0.424 / 0.334 / 0.986 / 0.638% | **0.455 / 0.541 / 0.635 / 0.508 / 0.927 / 0.807%** | **+2.09× / 1.93× / 1.50× / 1.52× / 0.94× / 1.27×** | [C] |
| cost/stop at 5m | 0.69 / 0.54 / 0.35 / 0.45 / 0.15 / 0.24R | **0.330 / 0.277 / 0.236 / 0.295 / 0.162 / 0.186R** | the four majors halve | [C] |
| Fear & Greed | 11 (extreme fear) | **13** (extreme fear) | +2; streak of 11 consecutive extreme-fear days becomes **12** | [F] |
| Breadth, % above 200d EMA | 15.2% (record) | **14.9%** (10/67) | −0.3pp | [G] |
| Breadth, median 7d / 30d | −8.0% / −25.1% (record) | **−10.8% / −28.4%** | **−2.8pp / −3.3pp** | [G] |
| Total cap / BTC dominance | $2.08T / 57.8% | **$2.021T / 58.54%** | −2.8% / **+0.74pp** | [H] |
| BTC funding (8h) | +0.0022% | **+0.00722%** (≈ +7.9%/yr) | 3.3×, still negligible | [D] |
| Top-trader L/S (BTC) | 2.98 (75% long) | **3.08** (75.5% long); 24h range 2.84–3.11, mean 3.00 | +0.10, more long into a lower price | [D] |
| BTC open interest | not recorded | **$5.77B**, −0.63% 24h, +0.68% 72h | flat | [D] |
| Spot-BTC ETF flows | −$61.1M Nov 23; −$1.79B week; −$3.59B month (reporting) | **unverified today** — see §4 | n/a | [I] |
| Live book | flat, $365.08 | **flat** — last live trade 2026-11-24 18:02:41, v26 activated 18:17:44 | 16h20m of v26, zero trades | [J] |

What actually moved, in one line each:

1. **Price:** −1.0% to −3.6% across the six. BTC and ETH printed their 24h low 2 bars ago, SOL and HYPE on the current bar, XRP and ZEC 17 bars ago; 24h range position is 0.06–0.26 except ZEC at 0.56.
2. **Volatility:** 2×ATR(5m) roughly doubled on the four majors and is now 0.455–0.927% across the board. That is the single largest quantitative change in this table.
3. **Structure:** unchanged in kind, extended in degree. Price sits 1.35–3.43% under the 1h EMA50 and 3.48–11.52% under the 1h EMA200; 10.1–22.2% under the daily EMA20.
4. **Sentiment:** F&G ticked up 11→13 while price made a new 24h low. The extreme-fear *regime* is 12 consecutive days (Nov 14–25). The record's "11 for 11 days" describes the regime, not the value: 11 printed on only three consecutive days (Nov 22–24).
5. **Not changed:** funding is still effectively zero on BTC (+0.72bp/8h) and negative on SOL/XRP; OI is flat; top-trader positioning is still ~3:1 long. Nothing here is leverage-driven.

---

## The tape

Per-coin readings at 10:38 UTC. `cv` is 1h close vs 1h EMA20, `slope` is the one-bar change in that EMA20, both computed the way `src/agent/tools.rs` computes `close_vs_ema_pct` / `ema20_slope_pct`. `LL` is the trailing run of strictly falling completed 1h lows (`playbook_review::lower_lows`). `new20-low/40` counts how many of the last 40 completed 1h bars set a new 20-bar low — a broader pressure read than the run count.

| coin | last (fut) | 24h | 7d | 30d | ATH (date) | from ATH | 1h EMA20 | cv | slope | RSI14 | LL | new20-low/40 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| BTC | 58,973.4 | −1.40% | −8.61% | −26.3% | 126,199.63 (2025-10-06) | −53.18% | 59,555.11 | −0.79% | −0.083% | 40.5 | 0 | 9 |
| ETH | 1,645.0 | −2.34% | −9.28% | −29.4% | 4,956.78 (2025-08-24) | −66.81% | 1,667.61 | −1.33% | −0.140% | 35.7 | 1 | 9 |
| SOL | 67.75 | −4.05% | −9.95% | −33.2% | 295.83 (2025-01-19) | −77.11% | 69.14 | −2.06% | −0.216% | 37.4 | **3** | 13 |
| XRP | 0.9128 | −1.96% | −8.44% | −29.3% | 3.6607 (2025-07-18) | −74.98% | 0.9219 | −0.64% | −0.068% | 48.5 | 1 | 7 |
| ZEC | 727.53 | −1.99% | −23.45% | −40.1% | 1,698.00 (2026-09-26) | −57.15% | 735.20 | −1.04% | −0.109% | 55.4 | 1 | 10 |
| HYPE | 57.98 | −7.90% | −15.71% | −24.0% | 97.74 (2026-10-29) | −40.62% | 59.83 | −2.99% | −0.314% | 30.4 | 1 | 11 |

Sources: 24h from the USD-M 24h ticker (spot differs by ≤0.1pp); 7d from 1h closes 168 bars back; 30d from the daily close 31 bars back; ATH and distance from 1d highs over the trailing 999 daily bars (HYPE has only 62 daily bars on Binance spot, so its ATH here is the 62-bar max, 2026-10-29 — the Nov 17 annex, sourcing CoinGlass, recorded $97.96 on Sep 23; venue difference, not reconciled); EMA/RSI/LL/ATR from Binance klines, 1h×399, 5m×399, 1m×399 completed bars. [B1–B6] [K1–K6] [C]

Trend context, price vs moving averages:

| coin | vs 1h EMA50 | vs 1h EMA200 | vs daily EMA20 | vs daily EMA50 | vs daily EMA200 | 24h range pos | dist. to 24h high |
|---|---|---|---|---|---|---|---|
| BTC | −1.67% | −4.85% | −11.2% | −18.5% | −21.1% | 0.220 | −2.64% |
| ETH | −2.39% | −5.66% | −12.8% | −22.1% | −26.6% | 0.163 | −3.68% |
| SOL | −3.43% | −6.17% | −13.0% | −23.3% | −28.2% | 0.106 | −4.62% |
| XRP | −1.35% | −3.48% | −10.1% | −20.3% | −29.5% | 0.255 | −2.09% |
| ZEC | −3.25% | −11.52% | −22.2% | −31.3% | −16.4% | 0.557 | −2.42% |
| HYPE | −5.29% | −9.34% | −12.9% | −21.5% | n/a (62 bars) | 0.059 | −8.38% |

ZEC's daily EMA200 sits *below* its EMA20/EMA50 because the September 2026 run is inside the 200-day window; it is the only coin whose long-run average has not yet rolled over. Everything else is below every average on both timeframes.

Trigger audit (v26 `selection` read literally):

| coin | 1h regime | 5m pair | 5m cross age | 1m cross age | qualifies? | why not |
|---|---|---|---|---|---|---|
| BTC | bear | down | 13 | 15 | **no** | 5m and 1m cross both >4 |
| ETH | bear | down | 39 | 38 | **no** | both >4 |
| SOL | bear | down | 40 | 38 | **no** | both >4; LL=3 also blocks longs |
| XRP | bear | down | 14 | 14 | **no** | both >4 |
| ZEC | bear | down | 38 | **3** | **no** | 1m is fresh, 5m is 38 bars old |
| HYPE | bear | down | 37 | 6 | **no** | 5m 37, 1m 6 |

The regime and the 5m pair now *agree* on all six (bearish/bearish), which is the mirror of yesterday's bearish/bullish split — the classic configuration where a short trigger is the only valid one and the pullback that produced the 5m up-cross has been erased. What is missing is freshness: the freshest 5m cross is BTC's at 13 bars, 3× the 0–4 window.

Washout gate (`1h RSI < 30` **and** 40-bar range position < 0.333): fires on none. All six sit in the bottom third of their 40-bar range (positions 0.040–0.188) and not one is under RSI 30. Closest is HYPE at 30.4 with position 0.040 — 0.4 points from firing while 8.4% below its 24h high; BTC is at RSI 40.5 and position 0.144, SOL at 37.4 and 0.060. The RSI leg is the only thing holding this gate shut.

---

## Regime, breadth, sentiment, flows

**Sentiment.** Fear & Greed **13** (extreme fear) on 2026-11-25, up from 11. Streak: 13, 11, 11, 11, 12, 12, 10, 11, 12, 10, 10, 13 = **12 consecutive days in extreme fear** (Nov 14–25). 30-day average **24.87** (the record's 29 was the average at the prior snapshot). The index has not printed above 30 since Nov 10 (32); Nov 11 was 29. [F]

**Breadth.** Universe: top 100 USDT spot pairs by 24h quote volume, minus 27 wrappers — tokenized equity (`NVDABUSDT`, `TSLABUSDT`, `QQQBUSDT`), stablecoins (`RLUSDUSDT`, `BFUSDUSDT`), gold (`XAUTUSDT`) — which carry no crypto breadth meaning. Clean universe 73; 67 have ≥200 daily bars.

| reading | value | comparable v26 reading |
|---|---|---|
| % above daily EMA200 | **14.9%** (10/67) | 15.2% |
| % above daily EMA50 | **13.7%** (10/73) | 15.2% |
| median 7d return | **−10.8%** | −8.0% |
| median 30d return | **−28.4%** | −25.1% |
| names above 200d | DODO, INIT, KITE, LISTA, MMT, NEAR, NIGHT, PROM, QNT, U | — |

The count of survivors is flat; the distribution behind it is 3pp worse on both windows. Breadth is not deteriorating by count because the weakest members are already below the average — it is deteriorating by magnitude. [G]

**Market cap and dominance.** Total cap **$2.021T**, 24h volume $69.95B, BTC dominance **58.54%**, ETH 9.92%. Dominance rose 0.74pp while the cap fell 2.8%: BTC is outperforming on the way down, which is what a risk-off tape looks like, not a rotation. CoinGecko also reports `market_cap_change_percentage_24h_usd` = −4.25%, which is not consistent with the −1.4% to −7.9% moves in the majors and is treated here as unreliable; only the level is used. [H]

**Positioning.** BTC funding **+0.00722%/8h** (≈+7.9% annualised), ETH +0.00421%, SOL **−0.00469%**, XRP **−0.00297%**, ZEC +0.01000%, HYPE +0.00054%. Negative funding on SOL and XRP with a 3:1 long top-trader ratio is the same squeeze fuel the v25/v26 records describe. Top-trader long/short (BTC, 1h, 24 obs): **3.08** latest, range 2.84–3.11, mean 3.00, 75.5% long accounts; global account ratio 2.70 (73.0% long). Open interest **$5.77B**, −0.63% over 24h, +0.68% over 72h — no deleveraging event, no fresh build. Perp basis is negative on all six (−2.8 to −8.8bp vs spot), i.e. perps at a small discount despite positive BTC funding. [D] [B1–B6]

**Flows — not verified today.** Farside returned HTTP 403 (Cloudflare interstitial) at 10:39 UTC, CoinDesk returned HTTP 429, and `api.sosovalue.com` did not resolve. No spot-BTC ETF flow figure for 2026-11-24 or 2026-11-25 could be retrieved from a primary source in this session. Last verified numbers, from reporting and dated: −$61.1M on Nov 23, −$1.79B for the week, −$3.59B month-to-date through Nov 20 (Farside via Axel Adler flow monitor, restated in the v26 record). Treat today's flow as unknown; do not assume the outflow streak continued or broke. [I]

---

## The cost math

Live cost model: 5bp taker + 2bp slippage per side + 1bp funding = **15bp of notional per round trip**. `cost/stop` in R = 0.15 ÷ stop% (stop% expressed in percent of price). Two stop variants: 2×ATR(14) on 5m (the v26 body) and 2×ATR(14) on 1m (the v23-era body and the fallback the change doc holds in reserve for a range regime).

| coin | 2×ATR(5m) | cost/stop | ≥0.5% floor | ≥0.7% floor | 2×ATR(1m) | cost/stop | ≥0.5% floor | 6.96R target dist. |
|---|---|---|---|---|---|---|---|---|
| BTC | 0.455% | **0.330R** | ❌ | ❌ | 0.162% | **0.925R** | ❌ | 3.17% |
| ETH | 0.541% | **0.277R** | ✅ | ❌ | 0.178% | **0.841R** | ❌ | 3.77% |
| SOL | 0.635% | **0.236R** | ✅ | ❌ | 0.224% | **0.671R** | ❌ | 4.42% |
| XRP | 0.508% | **0.295R** | ✅ | ❌ | 0.164% | **0.916R** | ❌ | 3.54% |
| ZEC | 0.927% | **0.162R** | ✅ | ✅ | 0.323% | **0.465R** | ❌ | 6.45% |
| HYPE | 0.807% | **0.186R** | ✅ | ✅ | 0.244% | **0.616R** | ❌ | 5.62% |

Arithmetic, one example each, so the table can be checked: BTC 5m ATR14 = $134.3 on a $58,973 mark → 0.228% of price; ×2 = 0.455%; 0.15 / 0.455 = 0.330R. BTC 1m ATR14 = $47.8 → 0.081%; ×2 = 0.162%; 0.15 / 0.162 = 0.926R. ZEC 1m ATR14 = $1.17 on $727.53 → 0.161%; ×2 = 0.323%; 0.15 / 0.323 = 0.465R.

Read the columns, not the coins:

- **The 0.5% floor is a 0.30R cost cap** at 15bp, and the 0.7% floor is 0.214R. Neither is expressed in cost: both are price rules whose R-equivalent is pinned at today's 15bp and drifts the moment the fee model changes.
- **Today five of six clear 0.5% and BTC misses by 4.5bp of stop distance** (0.455% vs 0.500%). BTC is refused at 0.330R while ETH is admitted at 0.277R and XRP at 0.295R. That ordering is what a cost gate is for; what it cannot tell you is whether any of the three has an edge.
- **At 0.7%, only ZEC and HYPE survive** — the two highest-ATR names in the set. That is the same selection the record's 0.7% backtest produced (14 trades, +15.8R) and it is a volatility selection, not a quality one.
- **No coin clears 0.5% on the 1m stop.** Every 1m-stop trade costs 0.47–0.93R in fees. To reach the same 0.30R cap at 2×ATR, the stop multiple would have to be **3.1× (ZEC) to 6.2× (BTC) the 1m ATR** — the wider stop that v23 already measured as loss-making, and wider than any stop this body has ever named.

Sizing at the live book ($365.08, 1% risk = $3.65, 10× leverage):

| coin | notional | margin | margin as % of equity |
|---|---|---|---|
| BTC | $802 | $80 | 22% |
| ETH | $674 | $67 | 18% |
| SOL | $575 | $57 | 16% |
| XRP | $718 | $72 | 20% |
| ZEC | $394 | $39 | 11% |
| HYPE | $452 | $45 | 12% |

Two positions now fit inside the 95% free-equity cap on every coin, which was not true at yesterday's 0.25% BTC stop (40% of equity for one position). The margin-rejection problem the v26 analysis flagged has been solved by volatility, not by the leverage rule. [B1–B6] [C]

---

## What this implies for v27

Ranked by expected effect per unit of change. Four are proposals to adopt; four are decisions to leave the body alone — including the two the v26 analysis ranked second and fourth (the 0.7% floor and the margin cap).

One correction to my own first framing, because it decides the ranking. The 0.5% price floor is **not** a disguised volatility rule: at a fixed 15bp round trip, 0.5% of price *is* 0.30R of cost, always, and ATR only decides which coins sit above the line. It went from admitting two coins to five because volatility doubled, and that is what a cost gate is supposed to do — admit the cheap trades and refuse the expensive ones. The floor's real defects are narrower: it is prose that `validate.rs` does not enforce, and it is denominated in a cost number (15bp) that candidate 3 is designed to change. Both are fixed by writing the same gate in R, which makes the R-form a precondition for candidate 3 rather than a P&L improvement — hence rank 2, not rank 1.

### 1. Veto longs while the 1h close is below the 1h EMA50. (Rank 1: direct P&L, one condition, no new plumbing.)

**Claim:** "1h close above a rising EMA20" is a bounce condition, not a trend condition, whenever EMA20 < EMA50. With price 1.35–3.43% below the 1h EMA50 and 3.48–11.52% below the 1h EMA200 on six of six coins, every long the body permits is counter-trend.

**Mechanism:** add to `selection`: "no long while the 1h close is below the 1h EMA50." The series is already fetched for the EMA20 — no new tool, no new call.

**Evidence for:** longs were the losing side in the measurement: 10 trades, 0 wins, −12.1R without the lower-low block. The existing lower-low veto binds on SOL only (LL=3) and is idle on the other five (LL 0–1), so the body's only long-side structure gate is doing almost nothing. Price is below both averages on every coin, and the daily EMA20 sits 10.1–22.2% above price.

**Evidence against:** unmeasured, and it may be the highest-cost condition in the book. A V-bottom puts price back above a rising EMA20 days before it reclaims EMA50, and 6.96R is paid at exactly that transition. This rule would refuse the first two or three days of every recovery. It also removes the only long-side trades the 1h regime filter ever admits, so if the tape bottoms in December, v27 takes no part in it.

**Measurement:** re-run 2026-11-10→24 with the veto. Confirm if it removes ≥1 of the 10 long trades and sumR rises. Then tag every forward long with `close vs 1h EMA50` and compare R across ≥20 longs. Kill if it removes a single target worth >2R in the first 20 forward longs.

### 2. Express the same 0.30R gate in R inside `validate.rs`. (Rank 2: zero P&L change today, but it is what makes candidate 3 safe.)

**Claim:** the refusal should be `0.0015 / stop_fraction > 0.30 → reject`. At 15bp that is exactly today's 0.5% floor; at 9bp it becomes a 0.30% floor, which is what a cost gate should become when costs fall.

**Mechanism:** one predicate in `validate.rs` beside the existing 15bp check, and deletion of the "0.5% of price" sentence from the body so the two cannot disagree.

**Evidence for:** the body already states the ratio in words ("one round trip is 15bp, a third of the risk in fees") and the validator does not implement it — it still refuses only a stop inside one round trip, so today's floor binds only when the model happens to obey a sentence. A maker pilot that halves the round trip to 9bp would silently turn the price floor into a 0.18R gate, twice as strict as the body intends, refusing exactly the trades the new cost model makes cheap. The R-form tracks that automatically.

**Evidence against:** it changes nothing observable at 15bp — same six coins, same admissions — so no forward trade can validate it. It is a refactor plus a test. And a pure R cap loosens automatically if funding or fees rise, which is backwards if the intent is to trade less when costs rise; the honest form may be "0.30R **and** never below 0.4% of price", which is two rules again.

**Measurement:** a unit test, not a backtest — a 0.499% stop is refused and a 0.501% stop passes at 15bp, and both flip when the model is set to 9bp. That test either passes or the change is not done.

### 3. Pilot maker entries and price the saving honestly. (Rank 3: largest arithmetic, real plumbing.)

**Claim:** at 33 trades per fortnight and today's BTC-like cost ratio, the 15bp round trip costs **10.9% of equity** (0.330R × 1% × 33). A 2bp maker entry with 2bp slip and a 7bp taker exit is 9bp, which takes the same 33 trades to **6.5%** — a 4.4-point saving per fortnight. The v26 analysis's "~10% of equity" is the gross cost, not the saving.

**Mechanism:** limit entry at the trigger price, taker exit. Requires an order type the live path does not use and a fill model none of the measurements have.

**Evidence for:** the arithmetic is exact and independent of the edge. One basis point of round trip is 0.022R per trade on BTC's 5m stop and 0.011R on ZEC's (0.031–0.062R on the 1m stops). At 33 trades a fortnight, every 2bp saved is ~1.5 points of equity.

**Evidence against:** adverse selection. The 24h efficiency ratio is 0.10 (BTC), 0.12 (XRP), 0.13 (ZEC), 0.20 (ETH) — the tape is chopping, so a limit at the cross price fills on the move *through* it, which is the failing side of a momentum trigger. HYPE at 0.56 is the exception, not the rule. The saving assumes identical fills and will not get them.

**Measurement:** 50 paper maker entries logging fill rate, time-to-fill and R against a market-entry control on the same signals. Confirm if fill rate ≥70% and mean R is within 0.1R of control; kill if fill rate <50% or mean R falls >0.3R.

### 4. Do not re-adopt the 1m stop for a range regime — it is inadmissible at taker costs at any multiple this body would name. (Rank 4: prevents a −39% class error; a decision, not code. Reverses change-doc next-measurement item 1.)

**Claim:** "if the 1h regime line does not keep the 5m stop out of chop, the 1m stop returns" cannot be executed. At 2×ATR(1m) the stop is 0.162–0.323% and the round trip is 0.47–0.93R. Even at a 9bp maker-assisted round trip it is 0.28–0.56R. `cost/stop` is a ratio of prices, so no ATR level fixes this: the multiple required to reach 0.30R is **3.1× (ZEC) to 6.2× (BTC) the 1m ATR**.

**Mechanism:** a decision in the change doc and the next body, not code: the 1m stop is retired as the range-regime fallback and replaced by "no trade" in chop, or by the 5m stop at reduced size.

**Evidence for:** the cost table — no coin clears even the 0.5% floor on the 1m stop today, and v23's grid already priced the wide-stop alternative at −39.4% over 90 days with a 50.6% drawdown. Both escape routes (wider multiple, cheaper fills) land in a measured loss or a 4–6× stop this body has never named.

**Evidence against:** v23's baseline (1m stop, 5× leverage, 95% margin reject) returned +27.0% on the Aug–Nov window precisely because the margin cap refused 254 of 284 signals, leaving the wide-stop tail. If that mechanism is real, the 1m stop is a leverage-selection device rather than a stop-selection one, and the cost objection is second-order to the 27% it produced. Existing data cannot separate the two.

**Measurement:** on a 90-day range window compare (a) 1m stop at 5× with the margin reject, (b) 5m stop at 10× with the 0.30R gate, (c) no trade when the 1h regime is neutral. If (a) reproduces +27% with n≥100 trades, keep it as a separate book; if it produces <40 trades, retire it on sample size.

### 5. Do not raise the floor to 0.7% of price. (Rank 5: reverses the v26 analysis's item 2.)

**Claim:** a 0.7% floor is a 0.214R cap, and as a *price* rule it refuses a 0.62% stop (0.242R) while admitting a 0.71% one (0.211R) — a boundary with no economic content. Its measured cell is also worse per trade.

**Mechanism:** none — leave the gate where it is until candidate 2 replaces its expression.

**Evidence for rejecting:** today it leaves ZEC and HYPE only, the two highest-ATR names; the measured 0.7% cell (14 trades, 29% win, +15.8R, +1.13R/trade) is worse per trade than the 0.5% cell (33 trades, 33%, +47.4R, +1.44R) on 60% fewer trades. The change doc's own sweep shows the floor monotonically removing P&L along with cost.

**Evidence against:** at 0.5% three of the four majors are admitted at 0.24–0.30R of cost, and v23 says the 5m stop loses badly in chop regardless of cost. If regime is the first-order problem and cost the second, the floor's level barely matters and the 0.7% cell's lower drawdown may be what survives out of sample. Nothing here separates the two.

**Measurement:** forward R of the 14 trades a 0.7% floor would have taken vs the 33 a 0.5% floor takes, once 20 trades exist. Confirm the rejection if the 0.5%-only trades average <0.5R net.

### 6. Do not touch leverage or the margin cap. (Rank 6: the problem it was meant to solve is gone.)

**Claim:** the v26 analysis's item 4 ("let the margin cap stop choosing trades") is moot. At today's stops a 1%-risk position needs 11–22% of equity in margin at 10×, so two positions fit on every coin. Yesterday's 40% figure came from a 0.25% BTC stop that is not on the tape today.

**Mechanism:** none.

**Evidence for:** the sizing table above. **Evidence against:** a compression back to 0.25% ATR restores the 40% case instantly, and the body's "at most two open" is still prose — `.env` line 97 sets `AGENT_MAX_POSITIONS=10` and `src/config.rs:396` defaults to 10, so the engine can hold five positions the body forbids. That is an exposure gap, not a leverage one.

**Measurement:** none needed for leverage — the table answers it. For the exposure gap: set `AGENT_MAX_POSITIONS=2`, then a cycle offering three qualifying cards must log two fills and one refusal.

### 7. The washout gate is calibrated to the Nov 10–14 cascade, not to this tape. (Rank 7: measurement first; no body change.)

**Claim:** requiring 1h RSI < 30 *and* a bottom-third range position is a conjunction of two lagging readings that fires on the capitulation candle itself, not on the drift after it. Today all six sit in the bottom third of their 40-bar range (0.040–0.188) and none is under RSI 30.

**Mechanism (if adopted later):** replace the RSI leg with "new 40-bar low", or lower the threshold to 32 — HYPE (30.4) clears the latter today; SOL (37.4) would need 38.

**Evidence for:** SOL at RSI 37.4 / position 0.060 and HYPE at 30.4 / 0.040 are washouts by price and not by RSI. The gate's purpose — no long into a falling knife — is served by the position leg alone.

**Evidence against:** the gate has never fired in a measurement, so there is no evidence it is either right or wrong; changing an unmeasured gate on one morning's readings is the pattern that produced v25. And loosening it admits longs, which candidate 1 is trying to remove.

**Measurement:** count 1h bars over the last 90 days with position < 0.15, split by whether RSI was < 30, and compare forward 6.96R outcomes on the long side. Do not change the body until n ≥ 20 per subset.

### 8. Hold the 5m freshness window at 0–4 bars; do not widen it. (Rank 8: no change, and the case for widening fails on today's numbers.)

**Claim:** the freshness gate is why nothing trades this morning, and that is correct behaviour. The freshest 5m cross is BTC's at 13 bars; widening to 0–8 admits nothing, and widening to 0–14 would admit BTC and XRP on 13–14-bar-old crosses already overtaken by a lower low.

**Mechanism:** none.

**Evidence for holding:** the gate removes 24 trades and 6R from the regime-only config, and those removed trades averaged +0.25R — yet per-trade expectancy rises (+0.94R → +1.44R). At $365 equity with a two-position cap, per-trade quality dominates trade count.

**Evidence against:** on total R the regime-only config wins (+53.4R vs +47.4R), so the gate is a 13% tax on P&L, and at n=33 that difference is inside the noise (CI +0.32..+2.91R).

**Measurement:** paired per-signal comparison — the same 249 signals scored with and without the gate, difference in mean R, paired bootstrap. Hold if the paired difference favours the gate at p<0.1.

---

## What would make this wrong

- **If the cost model does not change, candidate 2 changes nothing at all** — by construction, `0.0015/0.30` is 0.5% at 15bp. The R-form only becomes distinguishable from the price floor when the maker pilot lands or fees move, and the pilot may not reach 50 fills before v27 is itself superseded. Adopting the R-form is a bet that candidate 3 happens.

- **If the floor's 2/6→5/6 flip is a feature, the whole cost section is mis-framed.** I claim the flip is correct behaviour for a cost gate (ATR decided which coins clear a fixed 0.30R line). If instead a gate that changes the traded universe with volatility is harmful — because the edge, not the cost, is what differs across these coins — then the answer is a fixed *coin list* or a fixed stop distance, and candidate 2 plus every line of §The cost math is beside the point. Candidate 1 survives that reversal unchanged.

- **If the last 24 hours are the start of another cascade rather than a drift,** every cost calculation here is second-order. A 2% 5m ATR makes all six coins pass every floor; the constraint becomes the trigger, and the measurement window's +49.8R is the cascade, not the rule. That is the same criticism the v26 record makes of its own sample, and today's tape (all six at 24h lows, all six regimes bearish) is the shape of a continuation.

- **If F&G rising 11→13 while price makes a new low is a bottom,** the regime gate will hold v26 flat (or short) into the turn, and the 12-day extreme-fear streak will read in hindsight as the accumulation window. This is the single most likely way the whole framework is wrong: a lagging trend filter is by construction late at both ends.

- **If my breadth universe is not the v26 analyst's,** the 15.2%→14.9% comparison is not like-for-like. Twenty-seven of the top 100 by quote volume are tokenized-equity, stable or commodity wrappers with no crypto-breadth meaning; excluding them is a judgement, and including them changes both numerator and denominator. The medians (−8.0%→−10.8% on 7d, −25.1%→−28.4% on 30d) are the robust part of that table and they say the tape got worse, not better.

- **If the 22:54 snapshot was taken from raw venue candles including the forming bar,** then every "delta" above mixes a method change with a market change, and the honest statement is that the 1h RSI rose on SOL/XRP/ZEC/HYPE and fell on BTC/ETH only under my recomputation, not under the record's. The price and ATR deltas are not affected — those are levels and ranges — but the structure deltas are.

- **If ETF flows turned positive on Nov 24–25,** the bear case loses its demand-side leg and this document's silence on flows is the gap that matters. Farside was Cloudflare-blocked and CoinDesk rate-limited at 10:39 UTC; nothing here substitutes for that number.

- **If the maker saving is real and fills behave,** candidate 3 is worth 4.4 points of equity per fortnight and outranks everything above it. The ranking puts it third only because it needs plumbing that does not exist. That is an implementation ordering leaking into an effect ordering.

---

## Sources

All API retrievals were batched in one script; the window below is exact.

| tag | URL | retrieved (UTC) | result |
|---|---|---|---|
| B1–B6 | `https://api.binance.com/api/v3/ticker/24hr?symbol={BTC,ETH,SOL,XRP,ZEC,HYPE}USDT` | 2026-11-25 10:35:47 | ok |
| B1–B6 | `https://fapi.binance.com/fapi/v1/ticker/24hr?symbol=…` | 2026-11-25 10:35:47 | ok (used for 24h %) |
| K1–K6 | `https://api.binance.com/api/v3/klines?symbol=…&interval={1m,5m,1h}&limit=400` | 2026-11-25 10:35:48–10:36:21 | ok, 399 completed bars each |
| K1–K6 | `https://api.binance.com/api/v3/klines?symbol=…&interval=1d&limit=1000` | 2026-11-25 10:36 | ok; HYPE returns 62 bars |
| C | computed from K1–K6 with the definitions in `src/market/indicators.rs` (EMA SMA-seeded, `cross_age`, simple-average RSI/ATR) and `src/agent/playbook_review.rs` (`lower_lows`) | 2026-11-25 10:38:22 | — |
| D | `https://fapi.binance.com/fapi/v1/premiumIndex?symbol=…` | 2026-11-25 10:35:47 | ok |
| D | `https://fapi.binance.com/fapi/v1/openInterest?symbol=…` | 2026-11-25 10:35:47 | ok |
| D | `https://fapi.binance.com/futures/data/topLongShortAccountRatio?symbol=BTCUSDT&period=1h&limit=24` | 2026-11-25 10:35:47 | ok, 24 obs, oldest 11:00 |
| D | `https://fapi.binance.com/futures/data/globalLongShortAccountRatio?symbol=BTCUSDT&period=1h&limit=24` | 2026-11-25 10:35:47 | ok |
| D | `https://fapi.binance.com/futures/data/openInterestHist?symbol=BTCUSDT&period=1h&limit=72` | 2026-11-25 10:35:47 | ok, 72 obs |
| F | `https://api.alternative.me/fng/?limit=30` | 2026-11-25 10:35:47 | ok, 30 daily values |
| G | `https://api.binance.com/api/v3/ticker/24hr` (all symbols) | 2026-11-25 10:35:47 | ok, universe construction |
| G | `https://api.binance.com/api/v3/klines?symbol=<100 pairs>&interval=1d&limit=220` | 2026-11-25 10:36:22–10:38:03 | 100/100 ok |
| H | `https://api.coingecko.com/api/v3/global` | 2026-11-25 10:35:47 | ok, `updated_at` 1795602955 |
| I | `https://farside.co.uk/btc/` | 2026-11-25 10:39:11 | **HTTP 403** (Cloudflare) |
| I | `https://farside.co.uk/btc-etf-flows/` | 2026-11-25 10:39:31 | **HTTP 403** (Cloudflare challenge) |
| I | `https://www.coindesk.com/tag/bitcoin-etf` | 2026-11-25 10:39:11 | **HTTP 429** |
| I | `https://api.sosovalue.com/v1/etf/bitcoin/flow-history` | 2026-11-25 10:39:31 | **no connection** |
| J | `sqlite3 data/autobees.sqlite` — `queen_trades`, `queen_playbook_audit`, `queen_cycles` | 2026-11-25 10:37 | last live trade id 113 at 2026-11-24 18:02:41 (ZEC, −1.1452R); v26 active at audit row 22, 2026-11-24 18:17:44; latest cycle 3132 at 2026-11-25 10:35:47, outcome `hold` |
| J | `.env` line 97 (`AGENT_MAX_POSITIONS=10`); `src/config.rs:396` (default 10) | 2026-11-25 10:44 read | — |
| — | Baselines for deltas: `docs/playbook/v26.md`, `docs/ANALYSIS-2026-11-25-playbook-v26.md`, `docs/playbook/change-2026-11-25-v26.md`, `docs/playbook/change-2026-11-24-v23.md` | 2026-11-25 10:34 read | — |

Untagged numbers in the text ("the record says", "the 0.7% cell") come from those four documents at their stated snapshot times (2026-11-24 22:54 and 2026-11-24 00:00). Everything else is from the rows above. No claim in this document rests on a news article; the only reporting-sourced figures are the Nov 23–20 ETF flows, and they are labelled as unverified for today.
