# Regime review — playbook v10 against the 2026-11-13 tape

**Scope.** Active playbook v10 (approved 2026-11-12 02:50 UTC), the code that
actually enforces it at HEAD `552cb78`, and the live/paper record in
`data/autobees.sqlite`. Tape read from Binance USDⓈ-M public endpoints at
~01:35 UTC on 2026-11-13; engine snapshot from the running demo-venue session.

**Verdict in one line.** v10 is well matched to a tape whose correct action is
mostly *nothing*, and it survived the week by being flat — but its selection
rule no longer selects the market it describes, its short-side location guard
is no longer enforced by code, and its calibration response is discretionary
while the live record is 1 win in 8.

---

## 1. The tape

Risk-off downtrend, high correlation, neutral funding, deleveraging.

| metric | reading |
|---|---|
| BTC | 71.1k, −6.2% 7d, −12.9% 30d, −28.6% 12m, 3.3% of the 30d range, below EMA20/50/200 |
| ETH | 2,015, −9.9% 7d, −16.8% 30d, 41.5% below the 12m high |
| SOL | 81.5, −9.5% 7d, −21.8% 30d, 45% below the 12m high |
| breadth (top-50 crypto) | 9/50 above daily EMA50 (18%); median 30d −16.4%; 10/50 positive 30d |
| correlation (30d daily returns) | BTC/ETH 0.92, SOL/DOGE 0.93, all majors 0.76–0.93 |
| realised vol | RV30 36% (BTC) to 49% (ETH); daily ATR 3.2–5.1% |
| funding (top-50, 8h) | median +0.005% (+5.5% annualised), 10/50 negative, no capitulation extreme |
| BTC open interest | −2.4% over 48h while price fell 3.4% → deleveraging, not shorts piling in |
| 1h location | BTC RSI 15.8, 1h range position 0.14 (24-bar) / 0.09 (100-bar); ETH 44, XRP 43, BNB/BCH 32 |
| 15m confirmation | higher-low runs 1–3, last completed volume ratio 1.17–1.51 — no reclaim with expansion |
| outliers | ZEC +97% 90d but −27% 7d (RV 99%); JCT −53%/24h; AGT −31%; BARD +59%; ARIA +554% 30d |

**What that means.** Trend-following bias is short, but the entry *location* is
the worst part of the range: the majors are at 30d lows with 1h RSI in the
teens, funding is neutral and OI is falling. That is a late-short / squeeze
tape, not a fresh-breakdown tape. Mean-reversion longs have no positioning
extreme to lean on either. The only high-quality setups are (a) a confirmed
breakdown continuation or (b) a 15m reclaim with real volume. Until one prints,
cash is the position. The engine currently agrees: flat, no positions.

**The volume leaderboard is not the crypto market any more.** 240 of 946
mainnet symbols (25%) are TradFi perps — equities, HK/KR/CN equities,
commodities, indices, premarket. The real top-10 by 24h quote volume is
BTC, ETH, ZEC, SOL, XRP, HYPE, AGT, 1000PEPE, BNB, NEAR — but the venue's
top-15 carries eleven TradFi perps: SOXL, NVDA, XAU, SNDK, SPCX, SKHYNIX,
SOXS, MU, CL, KORU, XAG.
The crypto leaderboard itself is now contaminated with Alpha-listed movers:
JCT −53%/24h, AGT −31%, BARD +59%, ARIA +554%/30d.

**The demo venue is not a faithful mirror.** It quotes BTC 24h volume at
$124.8B against $11.9B on mainnet (≈10.5×), fabricates candle volume, and ranks
FXS at #7. Mainnet FXS is `SETTLING`, has no last price, and returns `{}` from
the 24h ticker; the demo venue still quotes it at 0.3034 and ranks it top-10.
The engine's watchlist is therefore BTC, BCH, XRP, ETH, DOGE, BNB, FXS, IDOL,
ARIA, JCT — a mix of majors, a delisting symbol, and synthetic-volume Alpha
names. None of that is v10's prose fault, but v10's `Top-10 by 24h quote volume`
is the rule being fed the bad data.

---

## 2. Section-by-section

| section | fit today | finding |
|---|---|---|
| `edge_thesis` | directionally right, one false premise | "price structure plus flow is two channels" is not what the code does: the `flow` channel is `news_sentiment` with a ≥2-mention floor. `taker_flow` exists in `src/agent/flow.rs` and is **never wired**. In a macro-bearish news week this manufactures a short quorum on an oversold BTC. |
| `risk_model` | cap is right, sizing is not | 1% cap and structure stops are sound. Calibration says the Queen is systematically overconfident (below), and "size down when calibration shows overconfidence" is prose only — the code deliberately does not scale the cap, and the Queen sizes to it (3 `risk_too_high` rejects in 24h at 4.59 vs 4.49). |
| `selection` | **stale** | The parameter block advertises `short_floor 0.25`, `chase_high 0.80`, `prior_low_bars 20`; commit `b2d1839` (2026-11-12 11:59 UTC) removed the range-extreme gate, and `parse_gate_params` now accepts those keys **and ignores them**. The prose "no short when range_pos_1h is under 0.25" is no longer code-enforced. `require_range_reading: false` also allows blind entries. |
| `invalidation` | right in principle, noisy in this tape | "Exit on the structure break" on 15m structure with 3–5% daily ATR is a noise stop. Recent live exits clustered at −0.1 to −0.2R via partials; no ATR floor in the rule. |
| `tool_preferences` | partly contradictory | Funding is neutral and correctly non-voting. News is the de facto short-side quorum channel, yet the playbook says "news only when the feed names the coin" — the code needs 2 coin-specific mentions for the `flow` vote, so the rule and the gate pull in opposite directions. |

**The two-channel rule is weaker than it looks.** The votes are
`price-structure` (trend/setup), `structure-15m` (long-only reclaim), and
`flow` (news sentiment). For a **short**, only `price-structure` + news can
agree; the 15m reclaim never votes short. For a **long**, `price-structure` +
`structure-15m` can agree, but both are the same price series, so the "second
channel" is not independent. In practice the quorum is one price read plus
either a headline or a same-series confirmation.

**What is actually enforced by code today**

- 2-vote quorum (`MIN_AGREEMENTS = 2`), with `flow` = news and a ≥2-mention floor;
- 1h lower-low run veto on new longs;
- 15m reclaim for longs (≥2 higher lows, close > EMA20, volume ≥ `volume_ratio`);
- 1% risk-at-stop cap, stop required, max positions, one position per coin;
- `require_range_reading` when the playbook sets it true (v10 sets it false).

**What is not enforced**

- short-side range floor / chase ceiling / prior-low breakdown confirmation
  (keys parsed and ignored);
- "one correlated long at a time" (prose; and asymmetric — nothing caps
  multiple correlated shorts in a 0.76–0.93 tape);
- "no funding-only entries", "never average or widen", "size down when
  calibration shows overconfidence" (prose, model discretion);
- a crypto-only universe, a liquidity floor, or exclusion of `SETTLING` names.

---

## 3. The live record

- **Live:** 10 closes, −$25.32, 1 win. Last pre-restart journal equity 447.82;
  post-restart venue equity 2,790.05 (peak 2,848.64). The discontinuity is a
  reconciliation flag, not a P&L signal.
- **Calibration:** 8 live samples, 1 hit (12.5%) against stated 0.50–0.60;
  Brier 0.283 — worse than a constant 0.5 forecast (0.25). Paper: 27 samples,
  11 hits (40.7%), Brier 0.272. Pooled effective: 4.3/16.1, Brier 0.278.
  (Small samples, wide error bars; the pooled 26.7% hit rate against ~53%
  stated confidence is the stronger signal than either book alone.)
- **Gate, last 24h:** 12 proposed, 6 range vetoes (all from the pre-removal
  build), 3 other, 3 `risk_too_high` rejections, no live opens. 556 decisions,
  14,171 tool calls, 2,633 workers, $0.15 spend, 758k tokens.
- **Discretion is doing the work.** Several journal entries show the Queen
  declining a code-`Allow` short (`short=[flow, price-structure]`) because the
  prose range floor says no. That is the right call today, but it is model
  mood, not a guard.

---

## 4. Failure modes in this tape

1. **Short the low, get squeezed.** The only hard short gate left is the news
   quorum. BTC at RSI 15.8 with neutral funding and falling OI is exactly where
   a squeeze starts; the 1% stop is the only defence. The prose floor is not
   enforced.
2. **Long the falling knife.** `price-structure` counts a washed-out setup as a
   long vote, and BTC is washed out. The 1h lower-low veto blocks it while the
   1h keeps printing lower lows — but the moment the 1h stops printing them,
   a 15m reclaim + volume can open a counter-trend long in a −13%/30d tape.
3. **Trade the wrong universe.** On a mainnet key the unfiltered
   `quote_volumes()` ranks TradFi perps into the top-10; on the demo key it
   ranks a `SETTLING` symbol and synthetic-volume Alpha names. `scan::universe`
   has no `underlyingType`/`status` filter.
4. **Overconfidence at the cap.** 12.5% live hit rate with 1% risk per trade is
   a −EV loop if the average win is not ≥7R. Nothing in the code or the playbook
   reduces size after the evidence.
5. **Governance gap.** v10 passed review with three dead parameter keys. The
   reviewer checks removed guards and duplicates, not whether the block's keys
   still mean anything, and the proposer prompt asks for three keys while the
   approved body carries six.

---

## 5. Recommended changes

Ordered by expected value. Nothing here activates itself.

### P0 — code/data (the prose cannot fix these)

1. **Filter the universe.** `underlyingType == COIN`, `status == TRADING`,
   exclude `SETTLING`/`PENDING_TRADING`, minimum 24h quote volume (e.g. $100M
   from a real source), and rank on real volume even in demo. A static
   high-liquidity list is an acceptable fallback.
2. **Restore a hard short-side location gate.** Either re-introduce
   `short_floor`/`chase_high`/breakdown confirmation or make the code honour
   the keys; do not leave it in prose. A short should need a completed 1h close
   below the prior 20-bar low on ≥1.5× volume, or `range_pos_1h ≥ 0.25`.
3. **Calibration-scaled risk, made explicit.** e.g. 0.25% while pooled Brier
   > 0.25 or live hit rate < 35% over the last 20 closes; 0.5% at Brier ≤ 0.25;
   1% only at Brier ≤ 0.22 with ≥20 live samples. If the owner wants this in
   the playbook rather than config, the Queen must be shown the number and the
   rule must be checkable.
4. **Correlation cap.** At most two concurrent positions in the same direction
   when pairwise 30d correlation ≥ 0.7; treat them as one risk unit. The
   current "one correlated long" is asymmetric and the tape is 0.76–0.93
   correlated.

### P1 — playbook text (v11 candidate)

5. **Remove dead keys** from the block and set `require_range_reading: true`.
   The block should contain only what the parser enforces:
   ```
   ---
   selection.volume_bars: 10
   selection.volume_ratio: 1.5
   selection.require_range_reading: true
   ---
   ```
6. **Say what `flow` is.** Either rename the channel to news sentiment in the
   prose, or wire `taker_flow` (already implemented) and require it to be
   independent of price structure.
7. **Add a regime stand-down clause.** When ≥70% of the top-50 crypto board is
   below its 1h EMA20 and `range_pos_1h < 0.20`, no new shorts except a
   confirmed breakdown, and no longs until a 15m reclaim with ≥1.5× volume.
   This codifies what the Queen is already doing by hand.
8. **Add an ATR floor to stops and an exit timeframe.** Stop at
   `max(structure, 0.75 × ATR14)`; exit on a completed 1h close through the
   level, not a 15m wick, unless volume ≥ 2×.
9. **Exclude delistings and new-listing chaos.** No position in a `SETTLING`
   symbol; no new listing under 30 days or with 1h ATR > 5% unless a dedicated
   high-volatility playbook exists.

### P2 — governance and ops

10. **Review dead parameters.** Reject a body whose block contains keys the
    parser ignores, and re-check the body against the current gate set, not
    just the diff. v10 is the proof.
11. **Reconcile the restart.** 447.82 → 2,790.05 without a fill is either a
    demo reset or an accounting bug; do not read PnL across it.
12. **Stand-down cadence.** After N hours with no quorum, reduce perception and
    worker cadence. $0.15/day is cheap, but 2,633 worker calls for zero fills
    is not free attention.

### Keep

The 1% ceiling, structure stops, no averaging, one position per coin, the
two-channel minimum, the 1h lower-low veto on longs, and the `min_profit_r`
close guard. Those are the parts that kept the book alive this week.

---

## 6. What to do *now*, before the next session

The nearest technical event is a break of the 30d lows: BTC 70.6k, ETH 1.98k,
SOL 80.4k — 0.6–1.6% away. With the range gate removed, the code can
short that break on price structure + macro-bearish news, and the only guard
is the 1% stop. If the break fails, that is a squeeze entry. Before the next
session, prefer P0 #2 (hard short-side gate) and P0 #3 (calibration-scaled
risk) over any prose edit; they are the two changes that alter the next
decision, not the next document.

If a v11 is proposed anyway, keep it small: drop the dead keys, set
`require_range_reading: true`, add the regime stand-down and the ATR stop floor,
and leave the risk cap at 1% until the live record has ≥20 closes.
