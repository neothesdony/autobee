# ADR 0011: NOUL Support Assessment

## Decision
**NOUL is NOT usable on the current local Laya server (`laya-rl-agent` / `laya-beebots-futures`).**

## Evidence
Tested against live server at `http://192.168.200.107:8000` with model `laya-beebots-futures`:

### NOUL returns ~1.0 for clearly false statements
| Question | Expected | Actual |
|---|---|---|
| "Is 2 + 2 = 5?" | 0.0 | 1.000 |
| "Does the sun rise in the west?" | 0.0 | 0.999 |
| "Is BTCUSDT > $1,000,000?" | 0.0 | 0.512 (with state) / 1.000 (without) |
| "Is BTCUSDT < $100?" | 0.0 | 1.000 |

### NOUL ignores criteria polarity
Reversing `{"true":..., "false":...}` has no effect — returns same probability.

### 2-way Choice also has order bias
| Coin | Up-first P(up) | Down-first P(up) |
|---|---|---|
| BTCUSDT | 1.000 | 0.446 |
| ETHUSDT | 1.000 | 0.000 |
| SOLUSDT | 0.833 | 0.297 |
| ZECUSDT | 0.931 | 0.269 |

## Root Cause
The local server identifies as `laya-rl-agent` (reinforcement learning agent) rather than the standard Jev System One model. The RL agent appears to have a strong "yes" bias and does not properly evaluate truth conditions.

## Implication for Perception Gate
**Must use 2-way Choice fallback (Task 5b)**:
- Forward + reversed order check
- Gate on agreement: P(up) ≥ 0.60 in BOTH orders → LONG; ≤ 0.40 in BOTH → SHORT
- No HOLD option in question
- Disagreement = no judgment (not averaged)

This matches the TypeSafe "jaggedness" guidance: "Reorder the options to double check that the answer stays consistent."

## Alternative
If a proper Jev System One model becomes available (the hosted API at `api.typesafe.ai`), NOUL should be re-evaluated. The TypeSafe docs explicitly recommend NOUL for binary judgments.