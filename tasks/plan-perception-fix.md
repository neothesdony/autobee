# Plan: Fix Perception Gate Defects

## Context
The post-optimize perception gate (`f06fa5a`) has correct question design but three structural defects:
1. **Reversed leg = constant HOLD** — option order swap produces P(HOLD) ≈ 0.98, making the "encoding invariance" merge a no-op
2. **News dominates** — 12 global headlines (unfiltered by coin) drive LONG 0.94; tape+marks contribute <0.1
3. **State contract mismatch** — instruction claims "1h/15m/5m/1m structure"; tape has 1h/15m only

## Root Cause Analysis
| Defect | Source |
|---|---|
| Reversed HOLD saturation | 3-way Choice with HOLD as "none of above" + first-option bias |
| News dominance | `PerceptionState::for_direction` sends all 12 headlines to every coin question |
| State mismatch | `TapeRow` never had 5m/1m fields; `build_tape` only computes 1h + 15m |

## Target Architecture
Replace the single threshold Choice with the TypeSafe-compliant pattern:
- **Companion Noul** for "clear edge?" (gate on P(yes) ≥ 0.7)
- **2-option Choice** for direction (up/down, no HOLD) — order-checked, not averaged
- **Score** for news direction on coin-filtered headlines
- **Code** enforces 0.60/0.40 thresholds from the model's P(up)

## Dependency Graph
```
build_tape (playbook_review.rs)          <-- adds 5m/1m or renames fields
    ↓
PerceptionState::for_direction (perception_state.rs)  <-- coin-filter news
    ↓
judge_news → NEWS_DIRECTION_LEVELS (labels.rs)        <-- Score, not Choice
    ↓
judge_recommendation (perception.rs)                  <-- Noul + 2-way Choice
    ↓
loop.rs gate                                         <-- Noul threshold + side check
    ↓
archive_market (archive.rs)                          <-- stores Noul + Choice + Score
```

## Risk Assessment
| Task | Risk | Mitigation |
|---|---|---|
| Add 5m/1m to TapeRow | Medium — candle fetch gaps | Fall back gracefully; don't break existing 1h/15m |
| Coin-filter news | Low — pure logic | Unit test with mocked headlines |
| Noul on local server | High — server rejected noul | Test noul path first; fallback to 2-way Choice |
| Change gate logic | Medium — affects veto | Keep old gate behind feature flag; A/B in shadow mode |

## Tasks (Vertical Slices)

### Task 1: Fix TapeRow contract — add 5m/1m or align instruction
**Files:** `src/agent/playbook_review.rs`, `src/agent/labels.rs`
**Acceptance:**
- [ ] `TapeRow` has `rsi_5m`, `vs_ema_5m_pct`, `volume_ratio_5m`, `atr_5m_pct` (or renamed `last` → `last_completed_1h_close` if 5m unavailable)
- [ ] `RECOMMENDATION_INSTRUCTIONS` matches actual fields (remove "5m/1m" claim if not adding)
- [ ] `build_tape` populates new fields or documentation explains gaps
**Verification:**
- [ ] `cargo test` passes
- [ ] Perception cycle completes without state parse errors

### Task 2: Coin-filter headlines in `for_direction`
**Files:** `src/agent/perception_state.rs`
**Acceptance:**
- [ ] `PerceptionState::for_direction` returns max 3 headlines containing the coin symbol (case-insensitive substring match on headline text)
- [ ] Headlines with no coin match are excluded from the per-coin state
- [ ] Global headlines retained in full-state for archive/debug
**Verification:**
- [ ] Unit test: 12 headlines → ≤3 per coin, no cross-coin leakage
- [ ] Integration: today's 10 coins × 5m cycles → log shows filtered counts

### Task 3: Replace news direction Choice with Score
**Files:** `src/agent/perception.rs`, `src/agent/labels.rs` (`NEWS_DIRECTION_LEVELS`), `src/agent/questions.rs`
**Acceptance:**
- [ ] `judge_news` calls `judge.score()` with `NEWS_DIRECTION_LEVELS` (5 levels, low→high)
- [ ] Returns the score index + distribution, not a Choice label
- [ ] Archive stores `news_direction_score` (0-4) and `news_direction_dist`
**Verification:**
- [ ] `cargo test` passes
- [ ] Score output varies with known bullish/bearish headline sets

### Task 4: Add companion Noul for "clear edge?" (spike first)
**Files:** `src/agent/perception.rs`, `src/agent/labels.rs`, `src/agent/loop.rs`
**Spike:** Test `noul` on local Laya with `{"type":"noul","instructions":"...","criteria":{"true":"...","false":"..."}}`
**Acceptance (if noul works):**
- [ ] `judge_recommendation` sends two questions per coin: Noul "Does this coin have a clear directional edge over 60 min?" + 2-option Choice "Which way?"
- [ ] Gate: Noul P(yes) ≥ 0.70 AND Choice P(up) ≥ 0.60 (LONG) / ≤ 0.40 (SHORT)
- [ ] Reversed-order check on Choice only; disagreement → no trade (not averaged)
**Acceptance (if noul fails — fallback):**
- [ ] Single 2-option Choice (up/down), forward + reversed order
- [ ] Gate: P(up) ≥ 0.60 in BOTH orders → LONG; ≤ 0.40 in BOTH → SHORT; else no judgment
- [ ] No HOLD option in the question
**Verification:**
- [ ] Deterministic on replayed states (8 identical calls = byte-identical)
- [ ] Order agreement ≥ 8/10 on today's cycles

### Task 5: Remove reversed-leg averaging from conviction/merge
**Files:** `src/agent/perception.rs` (`recommendation_from_pair`), `src/agent/loop.rs` (`confirm_hold_board`)
**Acceptance:**
- [ ] `recommendation_from_pair` returns `{forward, reversed, merged}` where `merged` is:
  - If Noul: forward Noul P(yes) ≥ 0.7 AND Choice side agrees both orders → side
  - Else: no judgment (HOLD with conviction = 0.5)
- [ ] `confirm_hold_board` uses merged decision, not averaged probability
- [ ] Archive stores both legs + merged for debugging
**Verification:**
- [ ] Today's 2,887 cycles replayed: veto count increases appropriately
- [ ] No all-HOLD boards unless genuinely no edge

### Task 6: Archive + measurement integration
**Files:** `src/archive.rs`, `scripts/measure_labels.py`
**Acceptance:**
- [ ] Archive stores: `noul_p_yes`, `choice_up_p`, `choice_down_p`, `choice_rev_up_p`, `choice_rev_down_p`, `news_score`, `news_dist`
- [ ] `measure_labels.py` reads new fields, reports calibration per component
- [ ] Card displays: Noul calibration, Choice order agreement, News score vs return
**Verification:**
- [ ] `python3 scripts/measure_labels.py --by-regime` runs without schema errors

## Checkpoints
| After Task | Action |
|---|---|
| 1 | Run `cargo test`; verify perception cycle with new tape fields |
| 3 | Run `cargo test`; verify news Score returns plausible distributions |
| 4 | **Human review**: confirm noul decision (works / fallback) before gate change |
| 6 | Run `measure_labels.py` on 2026-11-20..27 data; compare Brier scores |

## Rollback Plan
- Feature flag `PERCEPTION_V2` in `.env` (default off)
- Old gate path remains in `loop.rs` behind `if !v2 { old_gate() } else { new_gate() }`
- Archive schema is additive (new columns, no removals)
- Can flip flag instantly; no migration needed

## Success Metrics
| Metric | Current | Target |
|---|---|---|
| Reversed P(HOLD) mean | 0.985 | N/A (no HOLD in 2-way) |
| Order agreement (direction) | 3/10 | ≥ 8/10 |
| News-only P(LONG) | 0.94 | ≤ 0.60 (after coin-filter) |
| State instruction match | False | True |
| Conviction gate Brier (pooled) | 0.285 | ≤ 0.20 (calibrated) |