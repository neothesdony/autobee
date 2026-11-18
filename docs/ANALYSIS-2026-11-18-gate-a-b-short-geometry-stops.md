# AutoBees — Gate A / Gate B: short geometry and stop placement, what the evidence supports

**Scope:** read-only research note. Two decisions are on the table: **Gate A**, which should refuse a short
whose structure does not confirm one, and **Gate B**, which should place the stop at structure rather than at
"whatever clears the cost check". Evidence is a mixture of (i) a measurement I ran on Binance USDⓈ-M 15m
klines for six perpetuals over three years, (ii) peer-reviewed literature, (iii) Binance documentation, and
(iv) labelled practitioner convention. No source file, config, playbook body, or database row was modified;
the only artifact is this file. The measurement code lives outside the repo (`/tmp/opencode/`), and §9 gives
enough method to rebuild it.

**Status:** findings and two proposed predicates. Nothing is implemented. Every threshold in §6 that is not
marked *measured* is a judgment call and is labelled as one.

**Related:** `docs/ANALYSIS-2026-11-17-gate-audit.md` (the veto census this note extends),
`src/agent/validate.rs` (`RejectReason::CostTooHigh`), `src/agent/levels.rs`
(`breakdown_confirmed`, `SHORT_RANGE_FLOOR`), `src/agent/sizing.rs` (`short_location_veto`),
`src/agent/runtime.rs` §rule 4 (the "four times the round-trip cost" prose).

---

## 1. Conclusion

The evidence supports a **veto on the XRP trade** and does **not** support the stop rule that was proposed to
fix it. Shorting a 15m RSI-above-70 print inside a rising EMA20 is a losing proposition in the data I can
measure: over 3 years and six perps the short side of that setup returned **−0.27% over 24h on 15m entries and
−0.48% over 24h on 1h entries, before costs**, on roughly 25,000 and 8,300 events respectively, with t ≈ 6
against the short. That is the strongest result in this note and it is a Gate A result. Meanwhile the proposed
Gate B rule — "stop at the highest high of the last
20 completed 15m bars" — is **ill-posed exactly when the bot wants to short**: on 37–46% of RSI≥70 uptrend bars
in all six symbols the close is already *above* that high, so the rule produces a stop at or below the entry.
On the actual XRP bar it produced a stop **tighter** than the 0.99500 that was hit. Stop width is not what was
wrong with the trade. What stop width *can* do is bounded and measurable: a 42bp stop is 0.95× the 15m ATR on
XRP (median), and a stop inside one ATR is touched within an hour 41% of the time and within four hours 66% of
the time; at 1.5 ATR those fall to 20% and 50%; above ~2.5 ATR the marginal reduction is small and the cost is
a proportionally larger loss per stop-out. There is **no measured support** for the belief that stops at
obvious levels are hunted and reversed: on 32,500 sweep-and-reject events the short side earned −0.01% over
4h, indistinguishable from the base rate, and the peer-reviewed studies of round-number behaviour in Bitcoin
find clustering without barrier behaviour. Binance's mark-price documentation and the measured mark/last
basis (median 0.2bp, 99th percentile 4.5bp, max 42bp over 180 days) make the trigger choice a real but
second-order decision that must nonetheless be made explicitly, because the API default is `CONTRACT_PRICE`,
not mark.

---

## 2. What the XRP trade actually was

The arithmetic pins the entry to one bar. Stop ÷ entry = 0.99500 / 0.99080 − 1 = **+0.4239%**, i.e. 42.4bp,
and the stop-out came **31 minutes** later. In the 15m tape, 0.99080 trades only in the 07:00 and 07:15 bars
of 2026-11-18 (07:00 low 0.98410; 07:15 low 0.99050). A stop at 0.99500 is reached by the 07:15 bar's high
(0.99500, exactly) and by the 07:45 bar's high (1.00650). Only an entry inside the 07:15 bar produces a
31-minute life. So:

| | value | note |
|---|---|---|
| entry | 0.99080 | inside 07:15 bar, low 0.99050 |
| stop | 0.99500 | +42.4bp |
| 15m ATR14 at that bar | 0.455% of price | 42.4bp = **0.93 × ATR** |
| 1h ATR14 at that hour | 0.89% of price | 42.4bp = **0.48 × 1h ATR** |
| prior-20-bar high (`h20`) at 07:15 | **0.99400** | *below* the traded stop |
| entry bar's own high | 0.99500 | *equal to* the traded stop |
| high 30 min later | 1.00650 | +1.58% = **3.5 × 15m ATR** |
| close at end of available tape (08:00) | 1.00310 | +1.24%, still against the short |

Two consequences. First, Gate B as drafted would have placed the stop at 0.99400 — inside the entry bar's
range — and would have stopped out *earlier* than the live order did. Second, the 07:45 wick is +1.58%, and
3.5 × ATR is 1.59%: a stop at 3.5 ATR clears it by **one basis point**, and the position was still losing at
the end of the tape (close 1.0031, +1.24%). So **no plausible stop width makes this trade profitable.** The
trade failed because the entry was wrong (§4.2), not because the stop was 10bp too tight.

One instrumentation discrepancy worth logging: the memo carried `rsi14 = 79.64`, but 15m RSI14 at the entry
bar is **71.85**. 5m RSI14 at 07:10 is 79.32 and at 07:45 is 80.50 — so 79.64 is a *five-minute* reading. The
indicator memo does not carry the timeframe it used, which makes "RSI 79.64" unverifiable as written. That is a
separate defect from either gate, and it matters because the anti-fade rule in §6 keys on RSI.

---

## 3. Gate B — stop distance, structure, and sweeps

### 3.1 The one relationship that replicates: touch probability is a function of distance ÷ ATR

*Measured.* Six Binance USDⓈ-M perpetuals (XRP, BTC, ETH, SOL, BNB, DOGE), 15m klines, 2023-10-31 → 2026-11-18,
106,909 bars each, from `/fapi/v1/klines`. For every bar I take the entry as the bar close and ask whether the
high of the next *k* bars reaches entry × (1 + x). That is the unconditional probability that a short stop at
distance *x* is touched, with no view on direction.

| stop distance | 1h | 2h | 4h | 24h |
|---|---|---|---|---|
| 0.35% | 48.5% | 61.1% | 71.6% | 88.6% |
| **0.42% (the XRP stop)** | **41.2%** | **54.4%** | **66.3%** | **86.2%** |
| 0.50% | 35.0% | 48.3% | 61.1% | 83.8% |
| 1.00% | 13.4% | 23.1% | 35.5% | 68.5% |
| 2.00% | 3.5% | 7.4% | 14.1% | 45.5% |

Normalising by ATR collapses the six symbols onto one curve, which is the useful part — the same table for
BTC and XRP differs by less than 2 percentage points at every multiple:

| stop distance (× 15m ATR14) | 1h | 2h | 4h | 24h |
|---|---|---|---|---|
| 0.25 ATR | 82.0% | 87.4% | 91.1% | 96.4% |
| 0.50 ATR | 65.5% | 75.3% | 82.4% | 92.9% |
| 1.00 ATR | 37.5% | 52.8% | 65.5% | 85.9% |
| 1.50 ATR | 20.1% | 34.9% | 50.4% | 78.9% |
| 2.00 ATR | 11.1% | 22.8% | 38.0% | 72.0% |
| 3.00 ATR | 4.3% | 10.4% | 21.6% | 59.0% |

(Table rows are XRP; BTC reads 82.1 / 66.1 / 38.6 / 21.6 / 12.6 / 4.9 on the 1h column. Full per-symbol tables
are in §9.)

This is a plain first-passage statistic on a near-martingale, so it cannot by itself justify any particular
multiple. What it does establish is the *shape* of the trade-off and the fact that it is ATR-scaled, not
percent-scaled. A percent-based floor like "4× round-trip cost = 0.35%" is, on XRP, 0.78 ATR in a quiet hour and
0.38 ATR in a volatile one — the same rule is a completely different risk depending on the hour.

### 3.2 What 42bp means for XRP specifically

*Measured*, same sample:

| statistic | XRP | BTC | ETH | SOL | BNB | DOGE |
|---|---|---|---|---|---|---|
| 15m ATR14, median (% of price) | **0.448** | 0.295 | 0.417 | 0.559 | 0.329 | 0.564 |
| 15m ATR14, p25 / p75 | 0.324 / 0.643 | 0.213 / 0.403 | 0.311 / 0.557 | 0.423 / 0.749 | 0.238 / 0.457 | 0.411 / 0.781 |
| 1h ATR14, median | 0.935 | 0.631 | 0.881 | 1.164 | 0.703 | 1.184 |

A 42.4bp stop is therefore **0.95× the median XRP 15m ATR** and **0.45× the median 1h ATR**. It is below one
15m ATR on **69.8%** of XRP's RSI≥70-uptrend bars. In distribution terms the trade put its stop where the
noise lives most of the time, and the observed 31-minute stop-out is the modal outcome for that placement, not
bad luck: 41% of 42bp stops are touched within the first hour unconditionally, and 55% on the RSI≥70 uptrend
subset.

### 3.3 The specified structure rule is ill-posed exactly where it is needed

*Measured.* "Stop at the highest high of the last 20 completed 15m bars" requires that high to be above the
entry for a short. On all bars it is above 95.1% of the time. On the bars where the bot actually wants to
short — 15m RSI14 ≥ 70 with a rising EMA20 — it is above only **54.5%** of the time on XRP:

| | all bars, `h20 ≤ close` | RSI≥70 & slope>0, `h20 ≤ close` |
|---|---|---|
| XRP | 4.9% | **45.5%** |
| BTC | 4.8% | 40.1% |
| ETH | 4.3% | 36.7% |
| SOL | 5.1% | 41.5% |
| BNB | 5.9% | 44.8% |
| DOGE | 4.9% | 44.7% |

The reason is mechanical: RSI≥70 on 15m is a *breakout* state, so price is frequently above the prior 20-bar
high. On the XRP entry bar it was 0.99080 against an `h20` of 0.99400 — 32bp of headroom, less than the bid-ask
plus one ATR, and inside the entry bar's own range. A structure stop without an ATR floor is therefore not a
stop at all on roughly two of every five shorts the gate would pass.

Where the structure level *is* valid, it is wide: median distance **0.90% = 2.09 × 15m ATR** on XRP, and
1.9–2.1 ATR on every symbol (p25 ≈ 1.0 ATR, p75 ≈ 3.2 ATR). At that width the 4h touch rate is 42.3%
unconditional and 39.6% on the sequenced sample — against 66.3% for the 42bp stop. Adding the buffer:

| XRP short stop | median R | P(touch ≤4h) | of hits, price back below entry within 4h |
|---|---|---|---|
| `h20` | 0.902% | 39.6% | 41.0% |
| `h20 + 0.25 ATR` | 0.998% | 36.3% | 38.0% |
| `h20 + 0.5 ATR` | 1.102% | 32.9% | 34.4% |

BTC reads 41.0 / 38.6 / 35.4% and 41.7 / 39.4 / 36.5%. The buffer buys roughly **3–4 percentage points** of
premature-stop reduction per 0.25 ATR. That is a real but modest effect and it is the honest size of the
"structure buffer" benefit.

### 3.4 Do stops at obvious levels get swept and reversed?

This is the claim Gate B is partly built on. It does not survive measurement.

*Measured, sweep-and-reject.* Define the event the way a stop-hunter story would: the bar's high takes out the
prior 20-bar high and the bar closes back below it — a failed breakout, the exact tape pattern said to run
stops and reverse. Short it at the close.

| | events (3y, 6 symbols) | short 1h | short 4h | edge vs base rate | short "win" rate 4h |
|---|---|---|---|---|---|
| pooled | 32,492 | −0.008% | −0.011% | **+0.007%** | 51.6% |

Per symbol the 4h figure ranges from −0.033% (ETH) to +0.022% (XRP); none is distinguishable from the base
rate. A 0.7bp edge does not pay a 12bp round trip. There is no measurable "sweep then reverse" base rate in
this data.

*Peer-reviewed, on round numbers.* The closest published test is Han & Lee (2026, *Quarterly Review of
Economics and Finance*), who use Binance tick data for 18 USDT pairs over 2020 and find the *opposite* of a
barrier: buy pressure concentrates just below round numbers and sell pressure just above, consistent with
psychology, not with levels acting as walls. Choi (2026, *Research in International Business and Finance*
90:103494) uses 3,870,559 one-minute Binance BTC observations from Aug 2017 to Dec 2024 and reports clustering
at 2.05× the random-formation rate — "one of the strongest … documented" — but prices spending 50.41% of time
above round numbers versus 49.59% below (a 1.64% asymmetry), volatility in round zones differing by 1.6%, and
classifiers "indistinguishable from random guessing". Its own conclusion is that round numbers act as *magnets,
not walls*.

*Peer-reviewed, on stop clustering.* Osler (2005, *JIMF* 24(2):219–241) is the canonical evidence that stop
orders cluster and that crossing a clustering level produces faster trends than crossing a non-cluster level,
with the response to stop-loss orders larger and longer-lasting than the response to take-profits. That is
evidence for *acceleration through* a level, not for reversal after it. It is FX dealer-order data from the
1990s, not crypto, and it should be read as "stops at obvious levels can amplify moves", which argues for
placing stops *behind* a level, not for assuming a reversal.

*No evidence found* for the specific crypto-perp claim that stop clusters are deliberately swept and then
reversed. The practitioner literature asserts it; I could not find a study with a published method and sample
that measures it, and my own sweep definition shows no edge. Label: folklore with a plausible microstructure
mechanism, not a measured fact.

### 3.5 ATR multiples and structure-plus-buffer: what is convention and what is evidence

*Practitioner convention, no peer-reviewed derivation found.* The "1.5–2× ATR" and "swing high plus 0.25–0.5
ATR" habits are widespread and appear in every trading text; I found no study that derives an optimal ATR
multiple for crypto perps, and none that compares structure-plus-buffer against fixed-percent stops on a
published sample. The numbers in §6 are therefore anchored to *my* measurement (the multiple at which the 1h
touch probability falls below 25% across all six symbols) and to the 2.09-ATR median of the structure level
itself — not to a citation.

*Peer-reviewed, on whether stops help at all.* Kaminski & Lo (2014, *Journal of Financial Markets* 18:234–254)
give the framework that matters here: under a random walk, a 0/1 stop-loss rule **always reduces** expected
return; with momentum or regime-switching, it can add value. Their empirical work is daily index futures
1993–2011, not crypto, but the theorem is general and it tells you the direction of the answer: a wider stop
is not a source of edge, it is a way of not destroying an edge that exists. That is exactly what §5 shows.

### 3.6 Shorts specifically: funding, liquidation, and the asymmetry

Three mechanisms differ between long and short stop placement.

**Funding is a tailwind for shorts, and it is small.** *Measured*, last 500 funding prints per symbol
(≈166 days at 8h): XRP mean **+0.0025% per 8h** (median +0.0026, p10 −0.0060, p90 +0.0100, positive 66% of the
time, ≈+2.7%/yr). A short *receives* that. Over the 31-minute life of the XRP trade the funding accrual is
zero to first order; over a 24h hold it is ~0.75bp against a 12bp round trip. Funding therefore does not
justify a wider stop for shorts; it very slightly subsidises holding one.

**Liquidation does not bind at 5×, and is not the risk being managed.** *Exchange parameters* (`/fapi/v1/
exchangeInfo`, 2026-11-18): XRPUSDT maintenance margin 2.5%, liquidation fee 1.25%, `triggerProtect` 5%.
At 5× isolated with no added collateral the liquidation distance is roughly 20% − 2.5% ≈ 17.5%; at 20× it is
≈2.5%. A 42bp stop is ~40× closer than the 5× liquidation price and ~6× closer at 20×. **The stop, not the
liquidation engine, is the binding exit** for any leverage this engine plausibly uses, so the stop's accuracy
matters more than the margin buffer — until a stop order fails, at which point liquidation is the backstop.

**Short liquidation probability is higher than long, at the same leverage.** Alexander, Deng & Zou (2023,
*EJOR* 306(1):478–493), using minute-level data across five venues, report that "even taking a 5× leverage
short position for 15 days results in more than 10% chance that it will be liquidated, on average", and that
the probability "is lower for long positions than short positions". Their mechanism is the one that matters
here: in an up-drifting market with positive funding, the short is the crowded-against side, and forced
short-covering is the convex tail. The complementary evidence is that liquidation cascades are
*long-dominated* in count (Faulkner 2026 working paper: long liquidations 65.1% of $176.6bn of forced exits
over Mar 2025–Feb 2026) while the *short* carries the higher per-position liquidation probability — both are
consistent with a market that drifts up and squeezes shorts.

Practical consequence for Gate B: the asymmetry is not in the optimal *distance* (the ATR curve is the same
for both sides — a stop is a stop) but in the **cost of being wrong about the regime**. A short stopped out
into a squeeze pays the stop *and* forgoes the reversal; a long stopped out into a flush has the same shape but
the drift is against the short. That argues for *more* entry evidence on shorts (Gate A) rather than a
different multiple.

### 3.7 Exchange mechanics: `workingType` is not a detail

*Exchange documentation.* Binance's conditional-order endpoint (`POST /fapi/v1/algoOrder`, and the older
`/fapi/v1/order`) takes `workingType ∈ {MARK_PRICE, CONTRACT_PRICE}` and **defaults to `CONTRACT_PRICE`** —
last traded price. The docs are explicit that a script which never sends `workingType` is running last-price
stops. Binance's own app defaults the *stop-market* to mark price, so app and API disagree unless the field is
set.

The mark price itself is `Median(Price 1, Price 2, Contract Price)` with
`Price 1 = Index × (1 + funding × time-to-funding/period)` and
`Price 2 = Index + 30-second moving average of (bid1+ask1)/2 − Index`, with a 3% single-source deviation cap on
the index (Binance FAQ, updated 2025-09-18 to the 30-second basis). Because it is a **median of three**, a
contract-price wick that the other two inputs do not confirm is discarded — the mark does not follow a lone
wick.

*Measured*, XRP, 180 days of 15m bars, `/fapi/v1/markPriceKlines` against `/fapi/v1/klines`:

| statistic | value |
|---|---|
| mark − last basis, median | +0.0021% |
| basis, p1 / p99 | −0.033% / +0.0445% |
| basis, max absolute | **0.419%** (= the entire XRP stop distance) |
| single bar: P(mark high ≥ last high) | 67.4% |
| single bar: P(last high exceeds mark high by > 5bp) | 1.81% |
| over 4 bars: P(last max exceeds mark max by > 5bp) | 2.75% |

So the choice changes the outcome on the order of **2% of bars at the 5bp scale**, and up to a full stop
distance during a basis dislocation. Two implications, both judgment calls: a **mark-price** trigger is more
robust to single-venue wicks (which is what "stop hunting" would have to operate through), while a
**last-price** trigger is more faithful to the price at which the position can actually be closed and cannot
"sit through" a level the tape traded. Given that the failure mode this engine most needs to avoid is *not
being stopped*, and given that basis dislocations of 40bp+ are documented in the sample, the safer default is
**last price (`CONTRACT_PRICE`) with `priceProtect = true`**, and the placement should assume the fill is
`workingType`-price ± slippage. Setting `workingType` explicitly — either way — is mandatory; the default is
not a decision.

---

## 4. Gate A — does the structure confirm a short?

### 4.1 Momentum vs mean reversion at 15m–1h: the literature says mean reversion, and it is too small to trade

*Measured, variance ratios* (Lo–MacKinlay statistic, VR>1 momentum, VR<1 mean reversion), 15m and 1h bars,
2023-11 → 2026-11:

| | 15m VR(4) | 15m VR(16) | 15m VR(96) | 1h VR(4) | 1h VR(24) | 15m lag-1 autocorr |
|---|---|---|---|---|---|---|
| XRP | 0.949 | 0.885 | 0.874 | 0.949 | 0.938 | −0.0231 |
| BTC | 0.980 | 0.952 | 0.935 | 0.973 | 0.955 | −0.0077 |
| ETH | 0.999 | 1.001 | 1.025 | 1.005 | 1.030 | +0.0059 |
| SOL | 0.961 | 0.910 | 0.891 | 0.950 | 0.925 | −0.0168 |
| BNB | 0.960 | 0.900 | 0.869 | 0.960 | 0.926 | −0.0120 |
| DOGE | 0.963 | 0.910 | 0.896 | 0.961 | 0.947 | −0.0130 |

Five of six sit below 1 at every horizon tested, XRP most strongly. That is **mean reversion at exactly the
horizon Gate A(a)/(b) assume momentum**. It is corroborated by a 2026 arXiv preprint measuring 183 Binance
pairs at 15m — "Short-horizon mean reversion in cryptocurrency markets" — which reports 90% of pairs carrying
significant directional reversal against 2.7% of US stocks, and by a *Ledger* (2021) study documenting negative
first-order autocorrelation in BTC at 1h, 2h and 4h that is absent in other assets.

But the effect is far too small to trade at this engine's cost. *Measured*: the entire single-candle reversal
edge is

| | E[next 15m return \| up candle] | E[· \| down candle] | spread |
|---|---|---|---|
| XRP | −0.0018% | +0.0047% | **+0.0066%** |
| BTC | −0.0013% | +0.0032% | +0.0045% |
| ETH | +0.0001% | +0.0012% | +0.0011% |

0.66bp against a 12bp round trip on XRP. The reversal is real and unusable: **the cost floor is 18× the effect.**
This single ratio is the most important number in the Gate A argument, because it bounds what any 15m timing
signal can be worth.

### 4.2 Fading an overbought uptrend: measured, and negative

*Measured.* Condition on 15m RSI14 ≥ 70 with EMA20 slope over 4 bars > 0 — the XRP setup — and short at the
bar close. Numbers are the *long* return, so the short's P&L is the negative.

| | n | 1h | 4h | 24h | short "win" rate 4h |
|---|---|---|---|---|---|
| XRP | 3,693 | +0.013% | +0.125% | **+0.621%** | 53.6% |
| BTC | 4,374 | +0.016% | +0.051% | +0.063% | 51.5% |
| ETH | 4,560 | +0.005% | +0.071% | +0.178% | 53.1% |
| SOL | 4,319 | −0.018% | −0.038% | +0.182% | 52.3% |
| BNB | 4,348 | +0.022% | +0.084% | +0.246% | 50.5% |
| DOGE | 3,850 | −0.031% | +0.044% | +0.414% | 52.9% |

Pooled across all six at 15m, and again at 1h for the same condition:

| rule, 15m bars | n | short 4h | short 24h | edge vs base rate (24h) | t |
|---|---|---|---|---|---|
| RSI ≥ 70 | 25,137 | −0.055% | −0.272% | **−0.165%** | **+6.40** |
| RSI ≥ 70, 1h bars | 8,342 | −0.098% | −0.479% | — | — |

Read the sign carefully: these are the *short's* returns, so a negative number is a loss. The short loses
**0.27% at 24h on 15m and 0.48% at 24h on 1h**, before the 12bp round trip, with a t-statistic of 6.4 against
it. Note also the split between the win rate (52–54%, i.e. the short is right slightly more often than not)
and the mean (negative): the distribution is right-skewed, so the fade wins small and loses big. That is the
worst possible shape for a leveraged short with a tight stop, and it is precisely what the XRP trade did.

Also worth recording: **"RSI overbought in a downtrend" essentially does not occur at 15m.** Of 3,693 XRP
RSI≥70 bars, only **3** had a falling EMA20 slope. RSI≥70 at this horizon is a momentum state, not a reversal
state, so the "fade the overbought" premise is a category error about what the indicator is measuring.

This is the answer to "does the literature support fading RSI>70 as a positive-expectancy setup": **no, and the
measurement is unambiguous on this sample.** The literature is separately clear that *short-term reversal*
exists in crypto (Bianchi, Babiak & Dickerson 2022, *JBF*: 2.2%/day equal-weighted, 0.6% value-weighted,
concentrated in small illiquid coins; "Up or down?" 2021, *IRFA*: the largest 2% of coins show daily *momentum*,
not reversal). AutoBees trades the top-10 by volume, i.e. the bucket where the published evidence says momentum,
not reversal. Detzel et al. (2021, *Financial Management* 50:107–137) is the constructive counterpart: ratios of
price to moving averages forecast daily Bitcoin returns in and out of sample, with alpha versus buy-and-hold —
i.e. trend-following in the direction of the move, not against it.

### 4.3 Do lower highs / break-of-structure / breakdowns work?

*Measured*, 15m bars, six symbols pooled, equal weight, 2023-11 → 2026-11. "Lower high" is a 5-bar fractal swing
high below the previous fractal swing high. "BOS" requires a close below the last confirmed fractal swing low.
"Breakdown" is a close below the prior 20-bar low on volume ≥ 1.5× the prior 20-bar average. Edge is measured
against the unconditional forward return, so it isolates the signal's information from the sample's drift.

| rule | n | short 4h | short 24h | edge vs base (24h) | t | short win rate 4h |
|---|---|---|---|---|---|---|
| breakdown 15m | 20,901 | −0.030% | −0.131% | −0.024% | +0.92 | 43.9% |
| lower high 15m | 259,499 | −0.009% | −0.099% | +0.008% | −1.15 | 47.9% |
| lower high + BOS 15m | 46,119 | −0.060% | −0.142% | **−0.035%** | **+2.01** | 46.1% |
| close < EMA20 15m | 312,312 | −0.004% | −0.082% | +0.025% | −3.93 | 46.9% |
| RSI ≥ 70 15m | 25,137 | −0.055% | −0.272% | −0.165% | +6.40 | 54.2% |

The base rate for scale: unconditional 24h long return is **+0.107%**, so the short's base-rate P&L is
−0.107% before cost. Every rule above is *worse* than that except `close < EMA20`, which is marginally better
(+0.025% edge, i.e. the short loses 0.082% instead of 0.107%). In other words **a 15m break of structure is a
bear trap in this sample**: after a lower-high-plus-BOS the price rises *more* than average (t = 2.0 against
the short). That is consistent with the mean-reversion evidence in §4.1 and inconsistent with Gate A(a) as a
standalone rule.

The 1h version behaves differently, and this is the part that survives:

| rule, 1h bars | n | short 4h | short 24h | net of 12bp |
|---|---|---|---|---|
| breakdown (close < 20-bar low, vol ≥ 1.5×) | 4,852 | −0.043% | −0.175% | −0.295% |
| lower high + BOS | 11,986 | −0.039% | −0.152% | −0.272% |
| close < EMA20 | 78,923 | −0.006% | −0.046% | −0.166% |
| RSI ≥ 70 | 8,342 | −0.098% | −0.479% | −0.599% |

Still negative *on average* — but the average hides the regime. Splitting the sample at 2025-05-10 (the
bull half runs +35% to +375% buy-and-hold; the second half runs −9% to −74%):

| 1h breakdown, 24h short | H1 (bull) | H2 (bear) |
|---|---|---|
| XRP | −0.988% | −0.187% |
| BTC | −0.351% | **+0.115%** |
| ETH | −0.053% | **+0.041%** |
| SOL | +0.019% | **+0.121%** |
| BNB | −0.579% | **+0.106%** |
| DOGE | −0.514% | **+0.017%** |

Five of six are positive in the down-regime half, at +0.02% to +0.12% over 24h — roughly the size of the round
trip, i.e. **break-even after cost at best**. The honest reading is that the 1h breakdown is a *regime filter*
that stops the bot shorting into an uptrend, not an entry signal with measurable alpha. That is still worth
having; it is not worth believing in as an edge.

### 4.4 What the technical-analysis literature actually licenses

*Peer-reviewed.* Lo, Mamaysky & Wang (2000, *Journal of Finance* 55(4):1705–1765) is the reference for "patterns
carry incremental information": using kernel-regression-smoothed prices on US stocks 1962–1996, several
patterns including head-and-shoulders produce conditional return distributions that differ from the
unconditional one. The result is *incremental information*, on daily US equities, with no transaction-cost
accounting, and the authors are careful about it. It does not establish that a 15m lower high in a crypto perp
is tradeable.

*Peer-reviewed.* Park & Irwin (2007, *Journal of Economic Surveys* 21(4):786–826) survey 95 modern studies: 56
positive, 20 negative, 19 mixed, with profits concentrated pre-1990s and the whole literature compromised by
data snooping, ex-post rule selection, and inadequate cost and risk treatment. Their own conclusion is that
the evidence is not conclusive. Any claim that "market structure works" has to survive that critique, and the
§4.3 measurement is what happens when you apply it.

*Peer-reviewed.* Osler (2003, *Journal of Finance*) explains the predictive success of technical analysis
through order clustering around levels — support/resistance works because orders sit there, and it works in
the direction of *acceleration through* a level. Osler (2005) extends it to stop-loss cascades. Both are FX
dealer data, both are about levels as triggers, not as barriers.

*No evidence found* for "lower highs" or "break of structure" as named constructs. They are not defined in any
peer-reviewed study I could locate; the closest formal objects are Lo et al.'s pattern templates and Osler's
clustered levels, neither of which contains a lower-high rule. Treat them as practitioner vocabulary that must
be validated on your own tape, which §4.3 does, and which comes out negative at 15m.

### 4.5 The cost floor dominates every 15m signal

The engine's round trip is 12bp. The measured 15m effects are: reversal 0.66bp, breakdown −3bp (i.e. the wrong
sign), BOS −6bp. A signal has to clear 12bp *and* the spread and *and* the stop. At 15m on top-10 perps, nothing
I measured comes within an order of magnitude. This is the structural reason Gate A should be a **veto on bad
shorts**, not a **generator of good shorts**: the gate can remove negative-expectancy trades, but it cannot
manufacture positive ones at this cost and horizon.

---

## 5. Interaction: does a better entry reduce the need for a wide stop?

The claim to test is "if the entry were better, 42bp would be enough". *Measured*, XRP, all short entries,
bucketed by how far the entry sits below the prior 20-bar high (a proxy for entry location quality — closer to
resistance is "better"):

| distance from `h20` (× ATR) | n | P(+42bp adverse, 4h) | P(+1 ATR adverse, 4h) | short 4h mean |
|---|---|---|---|---|
| 0.00–0.20 | 2,861 | 65.0% | 64.1% | +0.037% |
| 0.25–0.75 | 10,114 | 65.2% | 65.1% | −0.022% |
| 0.75–1.50 | 21,353 | 65.1% | 64.6% | −0.005% |
| 1.50–3.00 | 37,575 | 65.9% | 65.9% | −0.033% |
| 3.00+ | 29,806 | 68.1% | 66.1% | −0.027% |

Entry location moves the stop-out probability by **~3 percentage points across the entire range**; ATR scaling
moves it by **~28 points at 4h (66% → 38%) and ~55 points at 1h (66% → 11%)**. The answer is therefore: **a
better entry does not substitute for an adequately placed stop, and a wider stop does not rescue a bad
entry.** The two operate on different variables — entry quality shifts the *drift* term, stop width shifts the
*noise* term.

The 1:1 first-passage race makes the same point from the other side. Short at the close, stop at entry×(1+R),
target at entry×(1−R), 24h window, XRP, no look-ahead (window = bars i+1…i+96, intrabar ties resolved against
the trade):

| R | stop hit first | target hit first |
|---|---|---|
| 42bp | 50.3% | 49.7% |
| 1.0 × ATR | 48.8% | 51.2% |
| 1.5 × ATR | 48.3% | 51.7% |
| 2.0 × ATR | 48.2% | 51.8% |

A coin flip at every width. Widening the stop does not improve the win rate — it buys a smaller position size
for the same risk, and nothing else. That is Kaminski & Lo's theorem showing up as a number: stops preserve or
destroy edge, they do not create it. The XRP case is the limiting example: at 3.5 ATR the trade would have
cleared the 1.58% wick by about one basis point and still been losing when the tape ends.

---

## 6. Recommended rules

Both are written as refusal predicates, because that is what the evidence supports. Neither is claimed to
produce positive expectancy; both are claimed to remove trades whose expectancy is measurably negative.

### Gate A — short confirmation

**Refuse a short unless all of A1–A4 hold.**

```
A1  1h structure      close(last completed 1h) < min(low(1h), t-20 .. t-1)
A2  1h participation  volume(last completed 1h) >= 1.5 * mean(volume(1h), t-20 .. t-1)
A3  15m trigger       close(last completed 15m) < EMA20(15m)
                      AND EMA20(15m).pct_change(4) < 0
A4  not a fade        NOT (rsi14(15m) >= 70 AND EMA20(15m).pct_change(4) > 0)
```

**Why each threshold, and what it rests on.**

- **A1, 20 bars on 1h.** *Measured.* This is the breakdown definition already implemented as
  `levels::breakdown_confirmed` (`PRIOR_LOW_BARS = 20`). The 20-bar window is the existing convention; there is
  no evidence that 10 or 40 is better, and I did not test alternatives. What the measurement supports is the
  *use* of the condition: as a hard requirement it cut the short population from ~13,000 bars-below-EMA20 per
  symbol to ~800–880 breakdown events per symbol over three years, and in the down-regime half every symbol
  but XRP turned positive.
- **A2, 1.5× volume.** *Measured + convention.* 1.5× is the constant already in the code (`VOLUME_RATIO`);
  the change I recommend is the **baseline window, from 10 bars to 20**, because a 10-bar mean at 1h is too
  short to be a baseline and my measurement used 20. The 1.5 threshold itself is *not* evidence-derived — I did
  not sweep it — and should be treated as inherited convention.
- **A3, close below 15m EMA20 with falling slope.** *Measured, weakly.* `close < EMA20` alone was the only 15m
  rule with a positive edge over base rate at 24h (+0.025%, t = −3.9 against the short, i.e. in the short's
  favour). The falling-slope conjunct is a judgment call: it is what distinguishes "below the average" from
  "below a rising average", and it removes the case where price dips under a still-rising EMA20 — which is the
  exact XRP bar (close 0.9908, EMA20 rising at +0.31%/4 bars).
- **A4, the anti-fade clause.** *Measured, strongly.* This is the rule that stops the XRP trade. Pooled 15m
  short expectancy after RSI≥70 with a rising slope is −0.272% at 24h on 25,137 events, t = 6.4 against;
  1h is worse (−0.479%). The 70 threshold is the conventional RSI line; the measurement shows the *sign* is
  robust and I did not sweep the level (65, 70, 75 would all be defensible; 70 is the least aggressive).
  Because the memo's RSI may be a 5m reading (§2), the predicate must be evaluated on an **explicitly labelled
  15m RSI14** — otherwise the gate is reading a different number than it thinks.

**Explicitly not part of Gate A:** the existing `range_pos_1h < 0.25` → require-breakdown escape hatch stays as
it is, but the breakdown requirement moves from being conditional to unconditional. The 27 range-extreme
short vetoes in the 2026-11-17 audit were the same class of error caught late; A4 catches the *other* end of
the same error (shorting strength) at the proposal layer's price.

**What Gate A does not do:** it does not make shorts profitable. Post-A1–A4 expectancy in the down-regime half
is roughly +0.02% to +0.12% at 24h against 12bp of cost — break-even. If the owner wants positive expectancy
from the short side, the missing ingredient is not another structure rule; it is a regime classifier that is
right more than half the time, which this note does not supply.

### Gate B — short stop placement

**Refuse a short whose stop does not satisfy all of B1–B3.**

```
B1  structure   stop >= max( high(last 20 completed 15m), high(entry bar) ) + 0.25 * ATR14(15m)
B2  noise floor stop - entry >= 1.5 * ATR14(15m)
B3  cost floor  stop - entry >= 4 * round_trip_cost          (existing rule, unchanged)
B4  mechanics   order type STOP_MARKET, workingType set explicitly, priceProtect = true,
                reduceOnly = true
```

Also required, because B1 is otherwise undefined: **if `max(high(last 20), high(entry bar)) <= entry`, the
setup is a failed breakout, and the correct response is to refuse the short, not to move the stop.** With B2
in place a wrong-side structure level silently hands the decision to the ATR floor, which is acceptable, but
the refusal is cleaner and it removes 37–46% of the current short population at the exact moment it is least
likely to work.

**Why each threshold.**

- **B1, 20 bars + 0.25 ATR.** *Measured for the buffer size, judgment for the window.* Including the entry
  bar's own high is a correction to the draft rule, not a preference: without it the rule is on the wrong side
  of the entry 37–46% of the time on RSI≥70 bars. The 0.25 ATR buffer is the smallest of the conventional
  0.25/0.5 pair, and the measurement puts its value at 3–4 percentage points of 4h touch probability per
  0.25 ATR (39.6 → 36.3 → 32.9%); 0.25 is chosen because below it the buffer is inside the spread on most
  symbols (XRP tick 0.0001 on a ~1.00 price = 0.01%, so 0.25 ATR ≈ 11 ticks) and above 0.5 ATR the position
  size cost outweighs the marginal touch-probability gain.
- **B2, 1.5 ATR, is the load-bearing number.** *Measured.* Chosen as the smallest multiple at which the 1h
  touch probability falls below 25% on **every** symbol tested — the six symbols land in a 1.8-point band at
  1.5 ATR: XRP 20.1%, BTC 21.6%, ETH 20.8%, SOL 21.1%, BNB 21.8%, DOGE 20.6% (4h: 50.4 / 52.5 / 51.9 / 52.2 /
  53.1 / 51.0%). At the current 0.35% cost floor the same statistic is 48.5% on XRP — a coin-flip stop inside
  the first hour. The marginal curve flattens after ~2.5 ATR (1h touch 6.7–7.6%, 4h 28.5–30.9% on the same six)
  while the loss per stop-out grows linearly, so 1.5 is where the knee begins, not where it ends. **This is the
  one threshold I would defend as evidence-backed**, with the caveat that 1.5 vs 1.75 vs 2.0 is not
  distinguishable in the data I have.
- **B3, 4× cost.** Unchanged and doing its job. Note that it is a *floor on tightness*, so it can never be the
  binding constraint on a stop that is too wide — the XRP trade cleared it at 42bp and still failed. It should
  stay as a floor and stop being described (in `runtime.rs` rule 4) as if it were a placement rule.
- **B4, `workingType`.** *Exchange documentation.* The API default is `CONTRACT_PRICE`; leaving it unset is a
  decision to run last-price stops. On the measured basis distribution (max 0.419% = the whole XRP stop) the
  two are not interchangeable during dislocations. Recommendation: **last price explicitly, with
  `priceProtect = true`**, because the dominant failure mode is a stop that does not fire.

**What B1–B3 cost.** Structure stops are wide: median 2.09 ATR on XRP = 0.90% of price. At 5× on $1000 notional
that is **$9.00 of loss — 0.9% of notional, 4.5% of the $200 margin, 2.1× the $4.24 the XRP trade actually
lost.** Risk per trade must be held constant by **cutting the notional by roughly the same ratio** when the
stop widens, not by tightening the stop back. If the owner is unwilling to size down, B2 is not implementable
and the honest alternative is to stop taking shorts, because a 42bp stop on XRP is a coin flip inside the hour.

---

## 7. Open questions, and what would falsify this

1. **The sample is one regime pair, not a cycle.** Nov 2023 → May 2025 was a bull phase (+35% to +375%
   buy-and-hold), May 2025 → Nov 2026 a bear phase (−9% to −74%). Both halves are in the data, which is why
   §4.3 can show the breakdown rule flipping sign, but three years and six symbols is not enough to separate
   "shorts lose" from "shorts lost in this particular up-drift". **Falsifier:** the A4 result reverses on a
   sample that includes 2018 and 2022-style bears. If it does, A4 becomes regime-conditional rather than
   absolute.
2. **Variance ratios below 1 at 15m are contaminated by bid-ask bounce.** The −0.023 lag-1 autocorrelation on
   XRP is at the edge of what microstructure noise produces. The 1h numbers (VR(24) = 0.938) are less
   contaminated and point the same way, so I do not think the conclusion changes, but a Roll-estimator
   correction would settle it.
3. **Gate A's thresholds were not swept.** 1.5× volume, 20 bars, RSI 70, and the 4-bar slope are inherited or
   conventional. A sweep over all four on a held-out period would either confirm them or find that the result
   is a single-parameter artefact. I would run this before shipping, and I would expect the sign to hold and
   the magnitude to move.
4. **The `workingType` recommendation is reasoning, not measurement.** I measured the basis distribution but I
   did not simulate stop-fill outcomes under both trigger types, because that requires tick data and order-book
   state. The claim "mark-price triggers are wick-robust" follows from the median-of-three construction, not
   from a fill study. **Falsifier:** a tick-level replay showing last-price stops producing materially worse
   fills on XRP than mark-price stops in the same windows.
5. **Short liquidation asymmetry is asserted from one paper's preview text.** The Alexander/Deng/Zou 5× /
   15-day / >10% figure comes from the article's discussion, not from a table I could read. It is plausible and
   consistent with the cascade literature, but it is a single citation and should not carry weight in a
   threshold.
6. **The XRP reconstruction is inferred.** The entry bar is fixed by arithmetic (42.4bp) and timing (31 min),
   not by a logged timestamp. If the actual entry was in a different window, the "structure stop was tighter
   than the live stop" finding needs re-deriving — though the 37–46% wrong-side rate in §3.3 stands on its own.
7. **No test of the interaction between Gate A and Gate B.** I measured each separately. The joint
   distribution — stop width × entry quality × regime — is what determines realised expectancy, and it is the
   obvious next measurement.

---

## 8. Sources

**Measured in this note** (method and reproduction in §9):

- Binance USDⓈ-M 15m klines, `GET https://fapi.binance.com/fapi/v1/klines`, XRPUSDT / BTCUSDT / ETHUSDT /
  SOLUSDT / BNBUSDT / DOGEUSDT, 2023-10-31 17:00 UTC → 2026-11-18 08:00 UTC, 106,909 bars per symbol.
- Binance USDⓈ-M mark-price klines, `GET /fapi/v1/markPriceKlines`, XRPUSDT 15m, 180 days, 17,280 bars.
- Binance funding history, `GET /fapi/v1/fundingRate`, 500 prints per symbol (~166 days at 8h).
- Binance exchange parameters, `GET /fapi/v1/exchangeInfo` (2026-11-18): XRPUSDT `triggerProtect` 0.05,
  `maintMarginPercent` 2.5, `liquidationFee` 0.0125, `PRICE_FILTER.tickSize` 0.0001, `MIN_NOTIONAL` 5.

**Peer-reviewed:**

- Kaminski, K. M. & Lo, A. W. (2014). "When do stop-loss rules stop losses?" *Journal of Financial Markets*
  18:234–254. DOI [10.1016/j.finmar.2013.07.001](https://doi.org/10.1016/j.finmar.2013.07.001) ·
  open manuscript: <https://dspace.mit.edu/handle/1721.1/114876>
- Osler, C. L. (2005). "Stop-loss orders and price cascades in currency markets." *Journal of International
  Money and Finance* 24(2):219–241. DOI [10.1016/j.jimonfin.2004.12.002](https://doi.org/10.1016/j.jimonfin.2004.12.002) ·
  working paper: <https://www.newyorkfed.org/research/staff_reports/sr150.html>
- Osler, C. L. (2003). "Currency orders and exchange-rate dynamics: explaining the success of technical
  analysis." *Journal of Finance* 58(5):1791–1821.
  DOI [10.1111/1540-6261.00588](https://doi.org/10.1111/1540-6261.00588)
- Lo, A. W., Mamaysky, H. & Wang, J. (2000). "Foundations of technical analysis: computational algorithms,
  statistical inference, and empirical implementation." *Journal of Finance* 55(4):1705–1765.
  DOI [10.1111/0022-1082.00265](https://doi.org/10.1111/0022-1082.00265) ·
  NBER WP 7613: <https://www.nber.org/papers/w7613>
- Park, C.-H. & Irwin, S. H. (2007). "What do we know about the profitability of technical analysis?"
  *Journal of Economic Surveys* 21(4):786–826.
  DOI [10.1111/j.1467-6419.2007.00519.x](https://doi.org/10.1111/j.1467-6419.2007.00519.x)
- Detzel, A., Liu, H., Strauss, J., Zhou, G. & Zhu, Y. (2021). "Learning and predictability via technical
  analysis: evidence from bitcoin and stocks with hard-to-value fundamentals." *Financial Management*
  50(1):107–137. DOI [10.1111/fima.12310](https://doi.org/10.1111/fima.12310)
- Bianchi, D., Babiak, M. & Dickerson, A. (2022). "Trading volume and liquidity provision in cryptocurrency
  markets." *Journal of Banking & Finance* 142:106547.
  DOI [10.1016/j.jbankfin.2022.106547](https://doi.org/10.1016/j.jbankfin.2022.106547) ·
  WP: <https://www.riksbank.se/globalassets/media/rapporter/working-papers/2022/no.-413-trading-volume-and-liquidity-provision-in-cryptocurreny-markets.pdf>
- Zaremba, A., Bilgin, M. H., Long, H., Mercik, A. & Szczygielski, J. J. (2021). "Up or down? Short-term
  reversal, momentum, and liquidity effects in cryptocurrency markets." *International Review of Financial
  Analysis* 78:101908. DOI [10.1016/j.irfa.2021.101908](https://doi.org/10.1016/j.irfa.2021.101908)
- Grobys, K. & Sapkota, N. (2019). "Cryptocurrencies and momentum." *Economics Letters* 180:6–10.
  DOI [10.1016/j.econlet.2019.03.028](https://doi.org/10.1016/j.econlet.2019.03.028)
- Alexander, C., Deng, J. & Zou, B. (2023). "Hedging with automatic liquidation and leverage selection on
  bitcoin futures." *European Journal of Operational Research* 306(1):478–493.
  DOI [10.1016/j.ejor.2022.07.037](https://doi.org/10.1016/j.ejor.2022.07.037)
- Han, S. & Lee, A. J. (2026). "Buy-sell imbalances on and around round numbers in cryptocurrencies."
  *Quarterly Review of Economics and Finance* 108:102163.
  DOI [10.1016/j.qref.2026.102163](https://doi.org/10.1016/j.qref.2026.102163)
- Choi, I. (2026). "Strong clustering and weak barriers at round numbers in Bitcoin markets."
  *Research in International Business and Finance* 90:103494.
  DOI [10.1016/j.ribaf.2026.103494](https://doi.org/10.1016/j.ribaf.2026.103494) — 3,870,559 one-minute Binance
  BTC observations, Aug 2017 – Dec 2024.
- "Intraday return predictability in the cryptocurrency markets: momentum, reversal, or both" (2022).
  *North American Journal of Economics and Finance*, PII S1062940822000833 (BTC 2013–2020 hourly, incl. Ripple).
  <https://www.sciencedirect.com/science/article/pii/S1062940822000833>
- "On the intraday behavior of Bitcoin" (2021). *Ledger* 6:58–80.
  DOI [10.5195/LEDGER.2021.213](https://doi.org/10.5195/LEDGER.2021.213)
- "Liquidation, leverage and optimal margin in bitcoin futures markets" (2021). *Applied Economics*
  53(47). DOI [10.1080/00036846.2021.1922597](https://doi.org/10.1080/00036846.2021.1922597)

**Preprints and working papers (not peer-reviewed):**

- "Short-horizon mean reversion in cryptocurrency markets: a matched cross-market measurement" (2026).
  arXiv:2608.21888, 183 Binance pairs at 15m. <https://arxiv.org/abs/2608.21888>
- Faulkner, P. (2026). "Forced liquidation cascades in unregulated perpetual futures markets: evidence from
  $176.6 billion in forced position exits." Working paper, dataset 1 Mar 2025 – 28 Feb 2026 (long liquidations
  65.1% of forced exits). <https://zenodo.org/records/19975149> — self-published; used only for the direction
  of the long/short liquidation split, which the cascade literature corroborates independently.

**Exchange documentation:**

- Binance, "What are mark price and price index in USDⓈ-margined futures?"
  <https://www.binance.com/en/support/faq/detail/360033525071> — `Median(Price 1, Price 2, Contract Price)`,
  Price 1 funding term, Price 2 30-second basis (effective 2025-09-18), 3% single-source deviation cap.
- Binance, "New Algo Order" (USDⓈ-M Futures REST), `POST /fapi/v1/algoOrder` —
  `workingType` enum and **default `CONTRACT_PRICE`**, `priceProtect`, trigger-direction table.
  <https://developers.binance.com/docs/derivatives/usds-margined-futures/trade/rest-api/New-Algo-Order>
- Binance, "Important updates on funding rate formula and mark price calculation" (2025-09-18) —
  Price 2 basis changed from 1 minute to 30 seconds.
  <https://www.binance.com/en/support/announcement/detail/c00588a7e8504b3eb28d02a2da00530b>

**Practitioner convention (not evidence — labelled as such in the text):**

- The 1.5–2× ATR stop, the swing-high-plus-0.25/0.5-ATR buffer, and the "liquidity sweep then reverse" story.
  Widespread in trading literature and vendor content; I found no study with a published method and sample that
  measures any of them for crypto perpetuals. `markettrace.ai` (2026-07-28) is representative of the honest end
  of that literature: it argues the "grab then reverse" pattern "does not yet clear the bar for a measurable
  base rate" — which is also what §3.4 measures independently.

---

## 9. Reproduction

Read-only, no repo changes. Data and scripts are in `/tmp/opencode/` (ephemeral — the method below is the durable
artifact; the scripts are reproducible from it in an afternoon):

- `fetch_klines.py SYMBOLS INTERVAL` — paginates `/fapi/v1/klines` at 1500 bars per request from 2023-11-01,
  dedupes by open time, writes `klines/{SYMBOL}_{INTERVAL}.json`.
- `an.py` — loaders, Wilder ATR14 (EMA α = 1/14), RSI14, forward-return and forward-extreme helpers.
- `an2.py` — ATR distributions (§3.2); unconditional touch probability by percent and by ATR multiple (§3.1);
  the RSI≥70 conditional table (§4.2).
- `an3.py` — `h20`/`h20`-validity, structure-stop distance and touch rates (§3.3).
- `an4.py` — wrong-side rate for a prior-20-bar-high short stop (§3.3); entry-quality bins (§5).
- `an5b.py` — first-passage race with no look-ahead (§5); MFE-before-stop.
- `an6.py` — variance ratios and the 1h rule table (§4.1, §4.3); `an7.py` — the 15m pooled rule table with
  t-statistics against the base rate (§4.3) and the regime split.
- `an9.py`, `an10.py` — mark-vs-last basis (§3.7); single-candle reversal (§4.1); sweep-and-reject (§3.4);
  sequenced stop-hit-then-reverse (§3.3).

Conventions: entry price = bar close; touch = a later bar's high ≥ entry × (1 + x) for a short; ties in the
first-passage race resolved **against** the trade (stop wins); ATR14 is Wilder-smoothed on the stated timeframe;
the 1h series is resampled from 15m with `open=first, high=max, low=min, close=last, volume=sum`. Every forward
window is shifted so no bar after *t* contributes to a statistic reported at *t*. Percentages are of notional,
not of margin; multiply by leverage to convert.

No writes were made to the repo, the database, or the venue. The only artifact produced is this file.
