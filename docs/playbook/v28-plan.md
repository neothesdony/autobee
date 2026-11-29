# Playbook v28 Plan

**Status:** Draft for execution. Based on v27 active body, v27 sweep results, 158-page evidence corpus, ATLAS post-mortems, and current market conditions (2026-11-25 snapshot).

**Constraint:** The 0.5% floor remains prose — Queen decides per card. `validate.rs` keeps `COST_RATIO_FLOOR = 1.0` (only refuses stop inside one round trip). All tests run with Queen-enforced floor.

---

## Phase 1: Measurement & Validation (Blocking)

| # | Task | Method | Pass Criteria | Owner |
|---|------|--------|---------------|-------|
| 1 | **90-day range test** | Run `measure_v27_sweep.py` on Aug 26–Nov 24 chop window with: v27 as-written, v27 + deadband off, v27 + EMA50 veto off, 1m stop (v23 baseline), 5m stop no regime gate | v27 beats −39.4% (v23 5m stop in chop); ideally approaches +27% (v23 1m stop). Deadband/veto contributions isolated. | |
| 2 | **Leverage ablation with gate ON** | Sweep 5× vs 10× on both 14-day trend and 90-day range windows. Measure: margin reject rate, which signals rejected, total R, avgR, max DD. | Clear winner on both windows, or regime-dependent leverage rule defined. | |
| 3 | **Prompt-variance replay** | Generate 3 paraphrases of v27 body (same rules, different wording). Run each through full analyzer pipeline on same 14-day tape. | Action agreement ≥80% across paraphrases. If failed → more rules must be code-enforced. | |
| 4 | **Mirror short veto test** | Run v27 + short veto ("no short while 1h prints ≥2 higher highs" + washout mirror) on bull window (2024 Q1 or synthetic). | Veto prevents counter-trend shorts without killing trend-following shorts. | |
| 5 | **Correlation threshold sweep** | Sweep correlation threshold (0.5, 0.6, 0.7, 0.8) × position cap (1, 2, 3) on both windows. Measure portfolio DD and R. | Optimal threshold/cap identified; 0.7 validated or changed. | |
| 6 | **Deadband range contribution** | Sub-test of #1: compare v27 vs v27-deadband-off on range window only. | Deadband improves chop P&L (reduces losses or increases wins). If not → remove deadband. | |

---

## Phase 2: Observability & Cost Model (Required Before Activation)

| # | Task | Method | Deliverable |
|---|------|--------|-------------|
| 7 | **Per-trade logging** | Extend thesis record / journal to log for every open: `stop_distance_pct`, `target_multiple` (6.96R → target_pct), `cost_ratio_realised` = (fees+slip)/stop_distance, `slippage_bps` = (fill−decision_mark)/entry×10000. | 20 live trades with complete cost data. |
| 8 | **Queen floor decision logging** | Add to card/journal: `floor_decision: "admit" \| "reject" \| "override"`, `floor_reason` (free text). Cost ratio at decision printed on card. | Audit trail of every Queen floor decision. |
| 9 | **Cost model validation** | Compare assumed 15bp round trip vs realised from #7. Flag if mean slippage ≠ 2bp or funding ≠ 1bp. | Calibrated cost model or documented deviation. |

---

## Phase 3: v28 Body Construction & Activation

| # | Task | Method | Gate |
|---|------|--------|------|
| 10 | **Draft v28 body** | Incorporate: coded floor reference removed (Queen decides), symmetric short veto, logging requirement, explicit correlation threshold, hedged edge thesis. Keep ≤500 words. | Body passes `validate_playbook_body`. |
| 11 | **Playbook review** | Run `playbook_review` analyzer on v28 candidate vs v27 active with current tape. | Verdict: `approve` with `fits_tape=true`, `code_claims_match=true`. |
| 12 | **Shadow A/B window** | Start shadow window with v28 body (Queen decides floor per card). Run for `shadow_trades` decisions. | Candidate beats live on expectancy, DD <25% equity, no dropped losing edge without shifted-window win. |
| 13 | **Activate v28** | `playbook activate 28 --reason "v28: range test passed, symmetric veto, logging, correlation threshold"` | All Phase 1 ✅, Phase 2 ✅, review ✅, shadow ✅. |

---

## Test Matrix Summary

| Window | Configs Tested | Key Metrics |
|--------|----------------|-------------|
| **14-day trend** (Nov 10–24) | v27, v27-deadband-off, v27-veto-off, v27-both-off, 5×, 10× | Reproduce +49.8R; isolate deadband/veto; leverage decision |
| **90-day range** (Aug 26–Nov 24) | v27, v27-deadband-off, v27-veto-off, 1m stop (v23), 5m no-regime | Must beat −39.4%; deadband/veto contribution; regime gate efficacy |
| **Bull window** (2024 Q1) | v27 + short veto | Short veto efficacy; no symmetric long veto regression |
| **Correlation sweep** | Both windows × thresholds × caps | Portfolio DD, R, trade count |

---

## Dependencies & Ordering

```
Phase 1 (parallelizable)
├── 1. Range test ──────────────────┐
├── 2. Leverage ablation ───────────┤
├── 3. Prompt variance ─────────────┤  All must PASS
├── 4. Mirror short veto ───────────┤  before Phase 3
├── 5. Correlation sweep ───────────┤
└── 6. Deadband range (subset of 1) ┘

Phase 2 (can start during Phase 1)
├── 7. Per-trade logging (code change)
├── 8. Queen floor decision logging (card/journal)
└── 9. Cost model validation (needs 7)

Phase 3 (sequential)
├── 10. Draft v28 body
├── 11. Playbook review
├── 12. Shadow A/B (needs 7,8 deployed)
└── 13. Activate
```

---

## Queen's Floor Decision Protocol (While Prose)

Since the floor stays prose, the Queen's process per card:

1. **Card prints**: `cost_ratio` (if stop priced) or `cost_warn` (adaptive, ATR-scaled; base 0.35R × (1 + 0.5×ATR_5m_pct))
2. **Queen reads**: stop distance % of price, cost ratio, ATR context
3. **Queen decides**: 
   - `admit` — stop ≥0.5% AND cost_ratio ≤0.30R (prose floor + cost gate)
   - `reject` — stop <0.5% OR cost_ratio >0.30R
   - `override` — admits despite floor (logs reason: "high conviction", "ATR expanding", etc.)
4. **Logged**: `floor_decision`, `floor_reason`, `stop_pct`, `cost_ratio` at decision time

This creates the audit trail needed to later decide whether to code the floor.

---

## Activation Checklist (v28)

| Item | Status |
|------|--------|
| 1. 90-day range test passed | ☐ |
| 2. Leverage ablation decided (5× / 10× / regime-dependent) | ☐ |
| 3. Prompt-variance replay ≥80% action agreement | ☐ |
| 4. Mirror short veto tested on bull window | ☐ |
| 5. Correlation threshold sweep completed | ☐ |
| 6. Deadband earns its place in range | ☐ |
| 7. Per-trade logging deployed (20 trades logged) | ☐ |
| 8. Queen floor decision logging deployed | ☐ |
| 9. Cost model validated against realised | ☐ |
| 10. v28 body reviewed & approved | ☐ |
| 11. Shadow A/B window promotes v28 | ☐ |
| 12. v28 activated, hashed, audit row written | ☐ |

**No owner override on unmeasured gates.** All 12 must be ✅.

---

## What This Plan Explicitly Does NOT Do

- ❌ Code `COST_RATIO_FLOOR = 0.30` in `validate.rs`
- ❌ Make 0.5% floor a hard refusal
- ❌ Change `AGENT_MAX_POSITIONS` from 10 → 2 in code (Queen enforces via prose)
- ❌ Change `AGENT_LEVERAGE` default from 10 → 5 in config (env var at runtime)

The Queen owns the risk decision. The code only refuses stops that can't pay for themselves (inside one round trip). Everything else is on the card for the Queen.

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

*Generated 2026-11-28. This plan expires when the range test completes or market regime shifts.*