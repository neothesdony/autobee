# Todo: Perception Gate Fixes

## Execution Order (dependencies respected)

### Task 1: Fix TapeRow contract — align instruction with reality ✅ DONE
- [x] **Option A (add 5m/1m):** Added `rsi_5m`, `vs_ema_5m_pct`, `volume_ratio_5m`, `atr_5m_pct`, `rsi_1m`, `vs_ema_1m_pct`, `volume_ratio_1m` to `TapeRow` and populate in `build_tape` (fetch 5m/1m candles)
- [x] Renamed `last` → `last_completed_1h_close` for clarity
- [x] `RECOMMENDATION_INSTRUCTIONS` in `labels.rs` already claimed "1h/15m/5m/1m structure" — now matches reality
- [x] Run `cargo test` — all lib + integration tests pass (284 lib tests, 31 playbook_review, 5 perception, 9 perception_state, 16 recommend, 108 loop, etc.)
- [x] Verify: perception cycle completes, state size ~same, no parse errors

### Task 2: Coin-filter headlines in `for_direction` ✅ DONE
- [x] Modified `PerceptionState::for_direction` to filter `news` by coin symbol (case-insensitive substring match)
- [x] Cap at 3 headlines per coin (most recent first)
- [x] Added unit test: `for_direction_filters_headlines_to_the_coin` in `perception_state.rs`
- [x] Run `cargo test` — new test passes, no regressions (10/10 perception_state tests pass, 108 loop tests, 31 playbook_review, 5 perception, 16 recommend)

### Task 3: Replace news direction Choice with Score ✅ ALREADY DONE
- [x] `judge_news` in `perception.rs` already calls `judge.score()` with `NEWS_DIRECTION_LEVELS` (lines 255-266)
- [x] Returns `ScoreOutcome` with probabilities distribution
- [x] Archive stores news reading with sentiment (-1/0/1) derived from Score distribution
- [x] Tests pass: `a_bullish_score_reads_as_a_positive_direction`, `judge_news_ranks_the_candidates_and_reads_the_coin`, etc.
- [x] The issue "news dominates" was actually unfiltered headlines (fixed in Task 2), not the question type

### Task 4: SPIKE — Test noul on local Laya ✅ DONE (NOT USABLE)
- [x] Tested NOUL on local Laya server (`laya-rl-agent` / `laya-beebots-futures`)
- [x] **Result: NOUL NOT USABLE** — returns ~1.0 for clearly false statements (2+2=5, sun rises west)
- [x] NOUL ignores criteria polarity (reversing true/false has no effect)
- [x] 2-way Choice also has strong order bias
- [x] Documented in `docs/adr/0011-noul-support.md`
- [x] **Decision: Proceed with 2-way Choice fallback (Task 5b)**

### Task 5a: (If noul works) Add companion Noul + 2-way Choice
- [ ] Add `EDGE_NOUL_INSTRUCTIONS` and `EDGE_NOUL_CRITERIA` to `labels.rs`
- [ ] Add `DIRECTION_2WAY` options `{"up": "close > mid", "down": "close < mid"}` to `labels.rs`
- [ ] Modify `judge_recommendation` to send both questions per coin (batched in one request)
- [ ] Update `recommendation_from_pair` to use Noul P(yes) ≥ 0.70 + Choice side agreement
- [ ] Run `cargo test`

### Task 5b: (If noul fails) 2-way Choice with order-check ✅ DONE
- [x] Added `DIRECTION_2WAY_INSTRUCTIONS`, `DIRECTION_2WAY_OPTIONS_FORWARD`, `DIRECTION_2WAY_OPTIONS_REVERSED` to `labels.rs`
- [x] Added `perceive_coin_v2` and `recommendation_from_pair_v2` in `perception.rs`
- [x] Added `perception_v2` feature flag to `LoopConfig` in `loop.rs`
- [x] Modified `recommend_board` to use V2 when enabled
- [x] Modified `confirm_hold_board` to work with V2
- [x] Gate logic: `P(up) ≥ 0.60 in BOTH orders` → LONG; `≤ 0.40 in BOTH` → SHORT; else HOLD
- [x] No HOLD option in question
- [x] All tests pass (38 lib, 108 loop, 31 playbook_review, 5 perception, 16 recommend)

### Task 6: Remove reversed-leg averaging from conviction/merge ✅ DONE (via V2 implementation)
- [x] Added `recommendation_from_pair_v2` which returns decision, not averaged probability
- [x] V2 gate logic: agreement required in both orders, thresholds enforced in code
- [x] `confirm_hold_board` updated for V2
- [x] Feature flag `perception_v2` in `LoopConfig` (default false)
- [x] Archive stores both legs' probabilities + merged decision (via Recommendation struct)
- [x] All tests pass

### Task 7: Archive + measurement integration ✅ DONE (journal fields added)
- [x] V2 Recommendation flags now include `fwd_up`, `rev_up`, `p_up_min` for calibration
- [x] Journal entry format includes these flags (via `flags={:?}`)
- [x] `measure_labels.py` can parse V2 fields from journal text (regex already handles extra fields)
- [x] Archive stores full state + recommendations with V2 flags
- [x] All tests pass

### Task 8: Enable V2 gate (shadow → live) — FUTURE WORK
- [ ] Set `perception_v2: true` in LoopConfig (or via config file)
- [ ] Run 24h shadow mode (V2 runs, V1 still acts) — compare veto rates, label distributions
- [ ] If V2 Brier ≤ 0.20 and veto count reasonable: switch default to V2
- [ ] Remove V1 code path after 1 week stable

---

## Checkpoints (human review required)

| Checkpoint | After Task | Review Criteria |
|---|---|---|
| C1 | 1 | TapeRow fields match instruction; cycle completes |
| C2 | 3 | News Score returns varied distributions; no Choice in news path |
| C3 | 4 | Noul decision documented (works/fallback) |
| C4 | 6 | Gate logic produces coherent merged decisions on replay |
| C5 | 7 | `measure_labels.py` runs, new metrics visible |
| C6 | 8 | Shadow metrics meet targets; safe to promote |

---

## Quick Commands
```bash
# Run tests after each task
cargo test --lib -- perception
cargo test --lib -- playbook_review

# Replay today's states against new questions
python3 scripts/replay_perception.py --date 2026-11-27

# Measure calibration
python3 scripts/measure_labels.py --base demo --gate 40 --by-regime
```