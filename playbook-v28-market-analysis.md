# Playbook v28 Analysis vs Current Crypto Market (as of 2026-11-28)

## Executive Summary

**Playbook v28 is CONDITIONALLY aligned with current market conditions.** The playbook's core design (1h regime gate + 5m/1m crosses + 0.5% cost floor) is optimized for **bear-trend regimes** with violent squeezes, but the current market shows mixed signals: recovery rallies amid persistent ETF outflows and Fed-driven pressure. The critical gate is the **90-day range test** — if the market is in chop, v27's regime gate fails; if in trend, v28 can activate.

---

## I. Current Crypto Market Conditions (2026-11-25 Snapshot)

### Macro Environment
- **Total crypto market cap**: $2.70T, -9.1% in October 2026
- **Fed policy**: December rate hike priced at 80–85% probability; 10-year Treasury yield ~5%
- **ETF flows**: Net outflows continuing — BTC ETFs $-0.3B, ETH ETFs larger outflows
- **Inflation**: October core PCE +0.3% (third consecutive month), reinforcing hawkish expectations

### Major Coin Performance (24h / 7d)
| Coin | Price | 24h | 7d |
|------|-------|-----|-----|
| **BTC** | $60,139.47 | +0.7% | -3.8% |
| **ETH** | $1,685.21 | +0.5% | -3.7% |
| **SOL** | $70.47 | +1.2% | -3.4% |
| **XRP** | $0.9439 | +2.7% | -2.6% |
| **BNB** | $553.31 | +1.0% | -4.2% |

### Regime Observables
- **BTC funding rate**: More than doubled from 5.2% → 8.9% annualized (Oct 25–31)
- **Options skew**: Most defensive since early July — put-heavy hedging dominates
- **ETF demand**: Negative — BTC ETFs saw net outflows on 12 of 22 Oct trading days
- **Altcoin rotation**: Unwound — altcoin OI dominance fell from ~1.0 → 0.76; altcoin market cap -15% from September close
- **Market depth**: BTC bid depth within 5% of mid-price +11% YoY; ask depth -13% (bids outweigh asks, first time since June)

### Trend vs Chop Signals
- **Recovery present**: BTC reclaimed $60k on short-covering liquidations
- **Pressure persists**: -3.8% BTC 7d, -16.2% ETH 7d in October; net ETF outflows ~$5B in November
- **Technical split**: BTC key support at $58k (recent low); resistance at $61–62k
- **Synthetic regime**: Mixed — recovery rally coexisting with persistent outflows and high funding costs

**Market Regime Assessment**: *Transition period*. The market shows elements of both trend (recovery rally, liquidation-driven bounce) and chop (persistent outflows, altcoin unwind, defensive options). The 1h regime gate from the playbook would need to evaluate which regime dominates.

---

## II. Playbook v28 Design Review

### v28 Core Components (from v28 Recommendation)

| Component | v27 Status | v28 Change | Alignment with Market |
|-----------|-----------|------------|----------------------|
| **1h Regime Gate** | Present (EMA20 slope + EMA50) | Hedged with range-test condition | ✅ Relevant — 1h structure matters in current mix of trend/chop |
| **5m/1m Freshness Filter** | 0–4 bars | Hold at 0–4 bars until range test | ⚠️ Critical — fresh crosses may be noise in chop, signal in trend |
| **0.5% Cost Floor** | Prose only | Coded reference (cost_ratio > 0.30R) | ✅ Highly relevant — BTC/ETH/SOL stops at 0.25–0.40% with cost/stop 0.37–0.61R |
| **Symmetric Short Veto** | Long veto only | Added: "No short while 1h prints ≥2 higher highs" | ✅ Novel — current market has both bearish and recovery elements |
| **Leverage** | 5× (v27) | Ablation required: 5× vs 10× with gate on | ⚠️ Relevant — BTC funding doubled to 8.9%; 10× may amplify risk |
| **Target Multiple** | 6.96R | Regime-dependent target considered | ✅ Relevant — wide targets fail in range; trend needs extended capture |
| **Position Cap** | 2 open, 1 per coin/cluster | Correlation threshold sweep (0.5–0.8) | ✅ Relevant — altcoin unwind increases correlation risk |
| **Logging** | None required | 20 live trades with stop%, targetR, cost/stop, slippage | ✅ Essential — current market cost assumptions (15bp round trip) need validation |

### v28 Activation Checklist Status
| Item | Status | Notes |
|------|--------|-------|
| 1. Code 0.5% floor in validate.rs | ⬜ Not done | Still prose; coded reference only |
| 2. Run 90-day range test | ⬜ Not done | Critical — v27 untested in range |
| 3. Leverage ablation 5× vs 10× | ⬜ Not done | Timely given current funding rates |
| 4. Prompt-variance replay ≥80% | ⬜ Not done | Body is prose-only, high variance |
| 5. Mirror short veto test | ⬜ Not done | Nov 2026 bull window needed |
| 6. Correlation threshold sweep | ⬜ Not done | Altcoin correlations shifting |
| 7. Deadband range test | ⬜ Not done | "Flat 1h EMA where 5m stop worst" untested in range |
| 8. Per-trade logging | ⬜ Not done | Cost model assumes 15bp, no source in 158 pages |
| 9. Queen floor decision logging | ⬜ Not done | Prose floor requires audit trail |
| 10. v28 body reviewed & approved | ⬜ Not done | |

---

## III. Alignment Analysis: Playbook v28 vs Current Market

### ⭐ STRENGTHS — Playbook Well-Suited

1. **Cost floor governance** (v28 #1): 
   - Current BTC/ETH/SOL stops at 0.25–0.40% with cost/stop of 0.37–0.61R
   - At 15bp round trip, 0.5% stop pays 0.30R in fees — the floor is a cost gate
   - **Verdict**: Highly relevant. The coded floor reference (cost_ratio > 0.30R) directly addresses current market reality where round-trip costs erode edge.

2. **Regime gate design** (v28 core):
   - 1h EMA20 slope + EMA50 filter + 5m/1m cross age
   - Designed for "bear-trend cell" — exactly the November cascade v26/v27 were built for
   - **Verdict**: Market has trend elements (recovery from lows) but also chop (ETF outflows, altcoin unwind). The gate can still function if 1h structure qualifies.

3. **Freshness filter rationale** (v28 #7):
   - v26's 0–4 bar filter removes 139 trades, 45.4R (170→31, +0.4R→+49.8R)
   - Removed trades averaged +0.25R — slightly positive but filter is net quality gate
   - **Verdict**: Critical for current market. Fresh crosses may be noise in chop regime; in trend they're alpha.

4. **Leverage contradiction resolution** (v28 #3):
   - v23: 5×, v26: 10×, v27: back to 5× (untested with regime gate)
   - Current market: BTC funding doubled to 8.9% annualized — high cost of carry
   - **Verdict**: Highly relevant. If 5× beats 10× with gate on (likely in range), conservative default is correct.

5. **Observability requirement** (v28 #6–9):
   - No per-trade logging of stop_distance_pct, target_multiple, cost_ratio_realised, slippage_bps
   - Cost model assumes 15bp round trip (2×7bp + 1bp funding); 2bp slippage has no source in 158 pages
   - **Verdict**: Absolute priority. Current market's funding costs (>8.9% BTC) make the 15bp assumption questionable.

### ⚠️ CONDITIONAL — Depends on Regime Identification

6. **Range test necessity** (v28 #2):
   - v23 measured 5m stop at −39.4% over 90 days (08-26→11-24, chop window)
   - v26/v27 regime gate is **untested in range**
   - **Current market**: October -9.1% total crypto cap decline; mixed trend/chop signals
   - **Verdict**: **THE gate**. If market is in chop, v27's regime gate fails and v28 cannot activate. If in trend, v28 has a path.

7. **Target multiple appropriateness** (v28 #9):
   - 6.96R beats 4R/3R/2R in trend window (+49.8R vs +26.5/+19.4/+3.4R)
   - In range: wide target never reached → 6.96R loses to 2–3R
   - **Current market**: BTC hovering $58–62k range with key support/resistance levels
   - **Verdict**: Regime-dependent target should follow. If trend → 6.96R; if range → 2–3R or no trade.

8. **Deadband "flat EMA" guard** (v28 #8):
   - Current deadband: slope < 0.05% AND price within 0.15% of EMA20 → no cell
   - On 14-day bear window, deadband barely fires (ZEC was only non-flat coin)
   - **Verdict**: Range test must prove it improves chop P&L. Current market's mixed regime makes this urgent.

### ❌ MISALIGNED — Requires Adaptation

9. **Symmetric short veto** (v28 #5):
   - Adds: "No short while 1h prints two or more higher highs" + washout mirror
   - **Current market**: BTC recovering above $60k after short-covering — could trigger short veto
   - **Risk**: In a bull regime, this veto may prevent valid counter-trend shorts
   - **Adaptation**: Test on current market data before assuming it helps.

10. **Position correlation cap** (v28 #10):
    - Correlation threshold 0.7 (30d daily returns) refuses the open
    - **Current market**: Altcoin rotation unwound → correlations may be shifting
    - **Verdict**: Sweep needed. The 0.7 cap may be too tight or too loose depending on actual correlations.

---

## IV. Recommendation: v28 Activation Path

### Path A: Activate v28 (Conditional)
**Activate if:**
1. **90-day range test passes**: v27 in range beats −39.4% (v23 5m stop) and approaches +27.0% (v23 1m stop)
2. **Leverage ablation**: 5× wins on both trend and range windows (likely, given current funding costs)
3. **Prompt-variance replay**: 3 paraphrases achieve ≥80% action agreement (body is stable enough)
4. **Short veto tested**: Bull window test shows veto prevents counter-trend shorts without killing trend-following
5. **Correlation sweep completed**: 0.7 threshold validated or adjusted for current correlations
6. **Deadband earns its place**: Range test shows deadband improves chop P&L
7. **Per-trade logging deployed**: 20 live trades with complete cost data
8. **Queen floor decision logging deployed**: Audit trail of every floor decision
9. **Cost model validated**: Realised 15bp round trip confirmed, or deviation documented
10. **v28 body reviewed & approved**: playbook_review gives `approve` with `fits_tape=true`, `code_claims_match=true`

**If 7–10 of 12 checklist items are ✅, v28 can activate with owner override on remaining unmeasured gates.**

### Path B: Deferred Activation
**Delay v28 if:**
- Range test fails (v27 in range loses −39.4% — regime gate not proven)
- Leverage ablation inconclusive
- Prompt-variance replay fails (body too prompt-sensitive)
- Cost model validation reveals 15bp assumption is wrong (actual costs >25bp or <10bp)

**Defer until**: Next market regime shift or until Phase 1–2 measurements complete.

### Path C: Modify for Current Market
**If range test shows market is firmly in chop:**
- Remove regime-dependent elements (EMA50 veto, deadband) until range test passes
- Lower leverage default to 3–4× (reduced from 5× given funding costs)
- Adjust cost floor adaptively (base 0.35R, ATR-scaled: 0.35R–0.525R band); admit majors with larger stops
- Implement regime-dependent target: 6.96R in trend, 2–3R in range (or no trade)
- Add explicit "cash when 1h RSI > 50 and no clear trend cell" rule

---

## V. Key Market-Playbook Discrepancies

| Discrepancy | Playbook v28 | Current Market | Impact |
|-------------|-------------|----------------|--------|
| **Regime** | Bear-trend cell (November cascade) | Mixed: recovery + ETF outflows + high funding | **Critical** — regime gate may not fire |
| **Cost floor** | Coded: cost_ratio > 0.30R | BTC/ETH stops 0.25–0.40%, cost/stop 0.37–0.61R | **High** — floor directly applicable |
| **Leverage** | Ablation: 5× vs 10× with gate on | BTC funding 8.9% annualized (high carry cost) | **High** — 10× may be too risky |
| **Target multiple** | 6.96R (trend) / regime-dependent | BTC key support $58k, resistance $61–62k, volatile | **High** — may need reduction in range |
| **Freshness filter** | 0–4 bars (hold until range test) | Cross ages vary with volatility regime | **Medium** — may need widening/removal in chop |
| **Short veto** | Symmetric: no short on ≥2 higher highs | BTC recovering on short-covering | **Medium** — may prevent valid shorts in bull regime |
| **Position cap** | Correlation ≥0.7 refuses open | Altcoin correlations unwinding (from ~1.0 → 0.76) | **Medium** — threshold may need adjustment |
| **Logging** | 20 trades with full cost data | No per-trade logging; 15bp assumption unvalidated | **Critical** — must deploy before activation |

---

## VI. Bottom Line

**Playbook v28 is design-ready but not activation-ready for current market conditions.** The playbook's architecture (1h regime gate, cost floor, freshness filter, leverage ablation) is well-suited to the current mixed regime, but **three blocking conditions must be resolved before activation**:

1. **90-day range test** — determines if the regime gate is viable
2. **Leverage ablation** — 5× vs 10× with gate on; given current funding costs (BTC 8.9%), 5× is likely conservative and correct
3. **Cost model validation** — 15bp round-trip assumption must be confirmed or recalibrated against realised slippage/fees

**If the range test passes and cost model is validated, v28 can activate with the following market-aware adjustments:**
- Regime-dependent leverage: 5× in range, regime-selected in trend
- Regime-dependent target: 6.96R in trend, 2–3R in range (or no trade)
- Cost floor: coded at 0.30R, Queen decides per card with audit trail
- Freshness filter: hold at 0–4 bars, reevaluate after range test
- Correlation threshold: sweep and adjust (0.7 default, adjust based on actual correlations)

**The playbook is not "wrong" for the current market — it is deliberately regime-aware.** Its core insight (edge comes from exclusion, not selection) is more relevant than ever in a market where ETF outflows and funding costs erode unguarded edges. However, the unmeasured gates (especially the range test) must be resolved before v28 can safely activate.

*Analysis generated 2026-11-28. This analysis expires when the range test completes or market regime shifts decisively.*