# Playbook v28 Recommendation — 2026-11-26

**Status:** Draft for review. Based on v27 active body, v27 sweep results, 158-page evidence corpus, ATLAS post-mortems, and current market conditions (2026-11-25 snapshot).

---

## Executive Summary

v27 is **not ready for long-term activation**. It passes the reproduction gate (reproduces v26's +49.8R on 31 trades) but fails three independent sufficiency checks:

| Check | Threshold | v27 Result | Verdict |
|-------|-----------|------------|---------|
| ATLAS trade-count gate | ≥20 trades | 31 | **Pass** |
| ATLAS Monte Carlo noise floor | >25 trades | 31 | **Marginal** (6 above) |
| FINSABER evaluation floor | 20 years / 100+ symbols | 14 days / 6 symbols | **Fail** |
| Corpus: cost model sources | N/A | 1 of 19 studies | **Fail** |
| Corpus: signal→action agreement | N/A | 92.9% → 36.4% | **High variance** |

**The core problem:** Every profitable variant in the lineage is profitable because of what it *excludes*, not what it selects. The 1m/5m crossover family is flat (−33.2R over 249 raw signals). v26's regime gate + freshness + floor excludes 218 of 249 signals to reach +49.8R. v27 adds two more exclusions (EMA50 long veto, flat-EMA deadband) that improve the *measured* window but remain untested in the regime where the 5m stop is known to fail (chop/range).

**v28 must:** (1) code the prose guards, (2) run the range test, (3) resolve the leverage contradiction with data, (4) close the signal→action agreement gap.

---

## v27 Body (Reference)

```markdown
## edge_thesis
The 1h trend is the edge, not the cross. In the November cascade a short cell — 1h regime, fresh 5m and 1m crosses, 0.5% floor — returned +49.8R over 31 trades; the same entries with the 5m freshness filter off returned +0.4R over 170. The crossover carries no edge of its own: what you exclude is what pays. This is 31 trades in one regime, so four winners must pay for twenty losers, and a fortnight is not a sample. Trade the cell, not the story.

## risk_model
Stop at 2×ATR(14) on the 5m, written before entry. A stop inside 0.5% of price does not qualify: one round trip is 15bp, a third of the risk; skip the coin, never widen the stop to fit it. Target 6.96R, fixed at entry. The exit is the stop, the target, or the guard; tightening is allowed, trimming is not. Risk 1% of equity: size = 1% × equity ÷ stop distance. Use 5× leverage; margin is notional ÷ 5 and must not pick the trade the stop picked. At most two open, one per coin and per correlated cluster.

## selection
Read the 1h first. A card qualifies only in a trend cell: the 1h close on the right side of the EMA20 with the slope the same way, the 5m pair ordered and its cross 0–4 bars old, the 1m cross 0–4 bars old, and the stop clearing 0.5%. A long also needs price above the 1h EMA50; below it the tape is a downtrend and the bounce is the trap. If the 1h EMA20 is flat — slope under 0.05% and price within 0.15% of it — there is no cell: no new position, whatever the 5m says. No long while the 1h prints two or more lower lows. In a washout — 1h RSI under 30 and price in the bottom third — no long without a completed 15m higher low and a close above the 15m EMA20, and no short without a completed 1h close below the prior 20-bar low. When no cell exists, cash.

## invalidation
Write the stop before entry: it is the only invalidation. The trade ends on the stop, the target, or the guard. After entry you may tighten the stop on the protective side and bring the target closer, never inside the distance floor. Never average, widen, move a stop to profit before the floor allows, or re-enter the same cross after a stop-out. A reversal is unavailable while the position is open.

## tool_preferences
`indicators` at 1m, 5m and 15m for the pair, cross age and ATR14; `close_vs_ema_pct` and `ema20_slope_pct` are the 1h regime even when the tf is 15m. `market` for 1h structure and range; `news` for the flow vote; funding and open interest as telemetry. Name the regime reading that qualified the card and report cost as a fraction of the stop before opening.
```

---

## What v28 Must Change (Priority Order)

### 1. Code the 0.5% Floor in `validate.rs` — **Blocker**

**Current state:** `validate.rs` refuses only `cost_ratio > 1.0` (stop inside one round trip = 15bp). The 0.5% floor is prose the Queen obeys.

**Why it matters:**
- BTC/ETH/SOL/XRP clear the prose floor at 0.25–0.40% stops but carry cost/stop of 0.37–0.61R
- At 15bp round trip, a 0.5% stop pays 0.30R in fees — the floor is a *cost gate*, not a quality gate
- Maker entries (5bp round trip) only become safe when the floor is coded; otherwise a fill at 5bp with a 0.25% stop still pays 0.20R

**Implementation:** Add `COST_RATIO_FLOOR = 0.30` to `validate.rs` (30% of risk to costs = 0.5% stop at 15bp). Refuse any card where `cost_ratio > COST_RATIO_FLOOR`.

**Test:** Re-run 14-day sweep with coded floor — majors should be rejected almost entirely; remaining trades should carry cost ≤0.2R.

---

### 2. Run the 90-Day Range Window Test — **Blocker**

**Current state:** v23 measured 5m stop at **−39.4%** over 90 days (08-26→11-24, chop window). v26/v27 regime gate is **untested in range**.

**Why it matters:** The regime gate is the *only* thing keeping the 5m stop out of chop. If it doesn't recognise range early enough, the 5m stop admits signals the 1m stop's cost math would have rejected.

**Test matrix required:**

| Config | Window | Expected |
|--------|--------|----------|
| v27 as written | 90d range (08-26→11-24) | Must not lose −39.4% |
| v27 + deadband off | same | Isolate deadband contribution |
| v27 + EMA50 veto off | same | Isolate veto contribution |
| 1m stop (v23 baseline) | same | +27.0% reference |

**Pass criterion:** v27 in range must beat v23's 5m stop (−39.4%) and ideally approach v23's 1m stop (+27.0%). If it cannot, the regime gate is not the switch v26 claims.

---

### 3. Leverage 5× vs 10× with Gate On — **Direct Ablation Required**

**Contradiction in the record:**
- v23: 5× leverage, 95%-margin reject filters 254/284 signals → *"selects volatility, not conviction, and that selection is the whole edge"*
- v26: Raised to 10× *"so margin never picks the trade the stop picked"*
- v27: Back to 5× (ATLAS liquidation-buffer rule + sweep's only ablation) — **but never tested with the regime gate active**

**Test:** Run v27 at 5× and 10× on both 14-day trend and 90-day range windows. Measure:
- Margin rejection rate and which signals get rejected
- Total R, avgR, max DD
- Whether the "margin reject = edge" claim holds with the gate on

**Decision rule:** If 5× beats 10× on both windows with gate on → 5×. If 10× wins on trend and 5× wins on range → regime-dependent leverage (code it). If neither is clear → conservative default 5×.

---

### 4. Prompt-Variance Replay — **High Variance Risk**

**Corpus finding:** Signal agreement across frontier LLMs = **92.9%**, action agreement = **36.4%**. The body/prompt is the real variable; a prose-only v27 is a high-variance change.

**Required:** Three paraphrases of v27 body (same rules, different wording), each run through the full analyzer pipeline. **Pass: action agreement ≥80% on the same tape.**

If failed: the rules are prompt-sensitive and cannot be trusted as a stable contract. Fix by making more rules code-enforced (floor, deadband, veto, cap).

---

### 5. Test the Mirror Veto on Shorts — **Untested Guard**

v27 adds: *"No long while the 1h prints two or more lower lows"* and washout gate for longs. **No symmetric veto on shorts** in a bull regime. In the current bear tape it never binds. In a bull tape it is untested.

**Test:** Run v27 on a bull window (e.g., 2024 Q1 or synthetic) with short veto: *"No short while the 1h prints two or more higher highs"* + washout mirror. Measure if it prevents counter-trend shorts.

---

### 6. Log Stop Fraction, Target R, Cost/Stop, Realised Slippage — **Observability Gap**

**Current state:** No per-trade logging of these four numbers. The cost model assumes 15bp round trip (2×7bp + 1bp funding); 2bp slippage has **no source in 158 pages**.

**Required:** For next 20 live trades, log:
- `stop_distance_pct` (2×ATR(5m) as % of entry)
- `target_multiple` (6.96R → target_pct = 6.96 × stop_distance_pct)
- `cost_ratio_realised` = (fees + slippage) / stop_distance
- `slippage_bps` = (fill − decision_mark) / entry × 10000

**Use:** Validate cost model, calibrate floor, detect adverse selection on maker entries.

---

### 7. Re-evaluate the 5m Freshness Filter (0–4 bars)

**Finding:** v26 analysis claimed it "removes 24 trades and 6R (−13%)". Sweep shows it removes **139 trades and 45.4R** (170 → 31, +0.4R → +49.8R). The filter is the *entire edge*, not a 13% cost.

**But:** The removed trades averaged **+0.25R** — slightly positive. The filter is a quality gate that is net negative on P&L in this window.

**v28 decision:** 
- **Option A:** Keep at 0–4 bars (current) — conservative, higher avgR
- **Option B:** Widen to 0–8 bars — 59 trades, +55.7R, avgR 0.94 (doubles stops for marginal total R)
- **Option C:** Remove entirely — rely on regime gate alone

**Recommendation:** Hold at 0–4 bars *until* range test. In chop, fresh crosses may be noise; in trend, they're signal. The range test will decide.

---

### 8. Flat-EMA Deadband: Earn Its Place in Range

**Current deadband:** slope < 0.05% AND price within 0.15% of EMA20 → no cell.

**Sweep results:**
- Deadband 0.05%/0.15%: 25 trades, 44% win, +57.1R, avgR 2.28
- Deadband 0.05%/0.25%: 24 trades, +50.2R, avgR 2.09 (equivalent)
- Both deadband + EMA50 veto: 22 trades, 50% win, **+60.7R**, avgR 2.76

**But:** On the 14-day bear window, the deadband **barely fires** (ZEC was the only non-flat coin). The claim *"flat 1h EMA is where 5m stop is worst"* remains **untested in range**.

**v28 action:** Range test must show the deadband improves P&L in chop. If it doesn't, remove it — it's complexity without evidence.

---

### 9. Target Multiple: 6.96R vs Regime

**Sweep:** 6.96R beats 4R/3R/2R in trend window (+49.8R vs +26.5/+19.4/+3.4R).

**Corpus contradiction:** Exit literature (158 pages) favors tighter stops and earlier profit capture. 6.96R needs ~12.6% hit rate; measured windows delivered 2.8–13.3%.

**v28 question:** Is 6.96R regime-appropriate?
- In trend: wide target captures extended moves → 6.96R wins
- In range: wide target never reached → 6.96R loses to 2–3R

**If regime-dependent leverage is adopted, regime-dependent target should follow.** Test: 6.96R in trend, 3R in range (with 1m stop — but 1m stop is inadmissible at 15bp, so range = no trade).

---

### 10. Two-Position Cap: Test Correlation Threshold

**Current state:** "At most two open, one per coin and per correlated cluster." Correlation cap at 0.7 (30d daily returns) is **untested** — corpus is silent on optimal position count/correlation for perps.

**Test:** Sweep correlation threshold (0.5, 0.6, 0.7, 0.8) and position cap (1, 2, 3) on both windows. Measure portfolio-level DD and R.

---

## Proposed v28 Body (Draft)

```markdown
## edge_thesis
The 1h regime gate is the edge. In the November bear cascade (14 days, 31 trades) a short cell — regime, fresh 5m/1m crosses, 0.5% cost floor — returned +49.8R; the same entries without the 5m freshness filter returned +0.4R over 170 trades. The crossover carries no edge: what you exclude pays. This is one regime, 31 trades, six above the noise floor. The range test is the gate; until it passes, the regime gate is an assertion, not a measurement. Trade the cell, not the story.

## risk_model
Stop at 2×ATR(14) on the 5m, written before entry. A stop inside 0.5% of price does not qualify — the code refuses cost_ratio > 0.30R. Target 6.96R, fixed at entry. The exit is the stop, the target, or the guard; tightening is allowed, trimming is not. Risk 1% of equity: size = 1% × equity ÷ stop distance. Use 5× leverage; margin is notional ÷ 5 and must not pick the trade the stop picked. At most two open, one per coin and per correlated cluster (30d correlation ≥ 0.7 refuses the open). Log stop fraction, target R, cost/stop and realised slippage for every trade.

## selection
Read the 1h first. A card qualifies only in a trend cell: the 1h close on the right side of the EMA20 with the slope the same way, the 5m pair ordered and its cross 0–4 bars old, the 1m cross 0–4 bars old, and the stop clearing the coded 0.5% floor. A long also needs price above the 1h EMA50; below it the tape is a downtrend and the bounce is the trap. If the 1h EMA20 is flat — slope under 0.05% and price within 0.15% of it — there is no cell: no new position, whatever the 5m says. No long while the 1h prints two or more lower lows. No short while the 1h prints two or more higher highs. In a washout — 1h RSI under 30 and price in the bottom third — no long without a completed 15m higher low and a close above the 15m EMA20; no short without a completed 1h close below the prior 20-bar low. When no cell exists, cash.

## invalidation
Write the stop before entry: it is the only invalidation. The trade ends on the stop, the target, or the guard. After entry you may tighten the stop on the protective side and bring the target closer, never inside the distance floor. Never average, widen, move a stop to profit before the floor allows, or re-enter the same cross after a stop-out. A reversal is unavailable while the position is open.

## tool_preferences
`indicators` at 1m, 5m and 15m for the pair, cross age and ATR14; `close_vs_ema_pct` and `ema20_slope_pct` are the 1h regime even when the tf is 15m. `market` for 1h structure and range; `news` for the flow vote; funding and open interest as telemetry. Name the regime reading that qualified the card and report cost as a fraction of the stop before opening.
```

**Word count:** ~495/500. Changes from v27:
- Coded floor reference (cost_ratio > 0.30R)
- Symmetric short veto (higher highs)
- Logging requirement
- Explicit correlation threshold (0.7)
- Edge thesis hedged with range-test condition

---

## Activation Checklist for v28

| Item | Status | Owner |
|------|--------|-------|
| 1. Code 0.5% floor in `validate.rs` (COST_RATIO_FLOOR = 0.30) | ☐ | |
| 2. Run 90-day range test (v27 vs v23 5m vs 1m) | ☐ | |
| 3. Leverage ablation 5× vs 10× with gate on (both windows) | ☐ | |
| 4. Prompt-variance replay (3 paraphrases, action agreement ≥80%) | ☐ | |
| 5. Mirror short veto test (bull window) | ☐ | |
| 6. Per-trade logging implemented (stop%, targetR, cost/stop, slip) | ☐ | |
| 7. Range test for deadband (does it improve chop P&L?) | ☐ | |
| 8. Correlation threshold sweep (0.5–0.8, cap 1–3) | ☐ | |
| 9. Maker-entry pilot (50 paper fills, adverse selection check) | ☐ | |
| 10. v28 body validated, hashed, audit row written | ☐ | |

**Activation rule:** All ☐ items must be ✅. No owner override on unmeasured gates.

---

## What Would Make This Wrong

1. **If the range test passes** — v27's deadband + veto + floor survive chop → v28 can be lighter (less hedging in thesis, fewer guards).

2. **If maker entries fill cleanly** — 4.4% equity/fortnight savings is real → cost floor can be lower (adaptive: 0.35R–0.525R band based on ATR_5m, admitting majors).

3. **If 10× leverage wins on trend with gate on** — v23's "margin reject = edge" was regime-specific → regime-dependent leverage.

4. **If prompt-variance replay passes** — action agreement ≥80% → prose body is stable; fewer code guards needed.

5. **If the 15bp cost assumption breaks** — actual fills show <10bp or >25bp → recalibrate floor, target, leverage together.

---

## Related Evidence Files

- `docs/ANALYSIS-2026-11-25-playbook-v26.md` — v26 measurement and contradictions
- `docs/playbook/v27.md` — active v27 body
- `scripts/measure_v27_sweep.py` — reproduction sweep
- `~/wiki/raw/autobees/playbook-evidence-2026-11-25.md` — 158-page corpus (80 rows, 9 contradictions, 13 gaps)
- `docs/playbook/change-2026-11-24-v23.md` — v23 honest measurement (the reset)
- `docs/superpowers/plans/2026-11-18-playbook-contract-hardening.md` — contract hardening branch
- `data/backups/autobees-before-v27.sqlite` — pre-v27 snapshot

---

## Appendix: Key Numbers at a Glance

| Metric | v23 (90d chop) | v26 (14d bear) | v27 (14d bear) | ATLAS Gate |
|--------|----------------|----------------|----------------|------------|
| Stop | 1m / 5m | 5m | 5m | — |
| Leverage | 5× | 10× | 5× | — |
| Trades | 30 / 186 | 249 / 31 | 31 / 22* | ≥20 |
| Win % | 37% / 50% | 15% / 35% | 35% / 50%* | — |
| Sum R | +27.0% / −39.4% | −33.2R / +49.8R | +49.8R / +60.7R* | — |
| Avg R | +0.85 / −0.21 | −0.13 / +1.61 | +1.61 / +2.76* | — |
| Bootstrap CI | −0.28..+1.97R | +0.32..+2.91R | +0.32..+2.91R | — |
| Cost floor | prose | prose | prose | — |
| Range tested | yes (5m fails) | no | no | — |

*With both deadband + EMA50 veto (22 trades)

---

*Generated 2026-11-26. This recommendation expires when the range test completes or market regime shifts.*