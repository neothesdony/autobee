# Evolution Loop Implementation Plan

## Goal
Expose the full playbook evolution loop (Shadow Replay → Promotion Gate → BrainAnalyzer Review → Activation) as a single CLI command so the 24h automation can run autonomously.

---

## Architecture Overview

```
┌─────────────────────────────────────────────────────────────────┐
│                    CLI: playbook evolve                         │
├─────────────────────────────────────────────────────────────────┤
│                                                                 │
│  1. FETCH & BUILD TAPE                                          │
│     ├── crypto-market-rank (token-rank, smart-money, social)   │
│     ├── binance-trading-signal (smart-money)                   │
│     └── MarketApi → build_tape() → TapeRow[]                   │
│                                                                 │
│  2. EVALUATE ACTIVE PLAYBOOK                                    │
│     ├── Regime gate checklist                                   │
│     └── 6 Invalidation triggers                                 │
│                                                                 │
│  3. DECISION                                                    │
│     ├── HOLD → notify, exit                                     │
│     └── TRIGGER → propose candidate vN+1                        │
│                                                                 │
│  4. SHADOW REPLAY (A/B)                                         │
│     ├── PaperExecutionEngine (active vN)                       │
│     ├── PaperExecutionEngine (candidate vN+1)                  │
│     ├── Same marks, same venue rules                           │
│     ├── Window: 25 trades OR 7 days                            │
│     └── Metrics: expectancy, drawdown, win_rate, brier         │
│                                                                 │
│  5. PROMOTION GATE (TwoDimensionalGate)                        │
│     ├── Expectancy: candidate > active + 0.05R                 │
│     ├── Drawdown: candidate ≤ active + 2%                      │
│     ├── Min trades: candidate ≥ 10                             │
│     └── Supersedure: active Brier > 0.35, samples ≥ 5          │
│                                                                 │
│  6. BRAIN ANALYZER REVIEW                                       │
│     ├── ChatTransport (deep model)                             │
│     ├── Reads: candidate, active, diff, tape                   │
│     ├── Verdict: approve/reject/uncertain                      │
│     ├── Deterministic combine (code vetoes > model)            │
│     └── Deadline: 60s                                          │
│                                                                 │
│  7. ACTIVATION                                                  │
│     ├── playbook activate N+1                                  │
│     ├── Export tracked copy                                    │
│     └── Audit trail                                            │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘
```

---

## Implementation Tasks

### Phase 1: Core Infrastructure (Week 1)

#### 1.1 Add `evolve` subcommand to `playbook.rs`
```rust
// src/bin/playbook.rs
match command {
    "evolve" => run_evolution(args).await,
    ...
}
```

#### 1.2 Create `EvolutionRunner` struct
```rust
// src/agent/evolution_runner.rs
pub struct EvolutionRunner {
    market: Arc<dyn MarketApi>,
    memory: Arc<Memory>,
    brain: Option<BrainAnalyzer>,
    config: EvolutionConfig,
}
```

#### 1.3 `EvolutionConfig` from env
```rust
pub struct EvolutionConfig {
    pub shadow_trades: usize,        // AGENT_SHADOW_TRADES (25)
    pub shadow_days: u64,            // 7
    pub evolve_min_trades: u64,      // AGENT_EVOLVE_MIN_TRADES (10)
    pub expectancy_threshold: f64,   // 0.05R
    pub drawdown_buffer: f64,        // 0.02 (2%)
    pub supersede_brier: f64,        // 0.35
    pub supersede_min_samples: i64,  // 5
    pub review_deadline_ms: u64,     // 60000
    pub perception_coins: usize,     // 6
}
```

---

### Phase 2: Tape Building & Evaluation (Week 1-2)

#### 2.1 Expose `build_tape()` as public async fn
```rust
// src/agent/playbook_review.rs (already has build_tape)
// Make it pub and add MarketApi trait for live data
```

#### 2.2 Implement `evaluate_playbook()`
```rust
pub async fn evaluate_playbook(
    active_body: &str,
    tape: &[TapeRow],
    funding_rates: &HashMap<String, f64>,
) -> EvaluationResult {
    // Returns: regime_ok, triggers[], rationale
}
```

#### 2.3 Trigger detection logic
```rust
pub struct Triggers {
    pub reclaim_3majors: bool,      // T1
    pub funding_under_5pct: bool,   // T2
    pub etf_positive_5d: bool,      // T3
    pub correlation_over_08: bool,  // T4
    pub cost_drift_over_20bp: bool, // T5
    pub range_test_degraded: bool,  // T6
}
```

---

### Phase 3: Shadow Replay (Week 2)

#### 3.1 Extract `PaperExecutionEngine` to be reusable
```rust
// src/agent/paper_engine.rs (new or existing)
pub struct PaperExecutionEngine {
    config: PaperConfig,
    marks: Arc<RwLock<HashMap<String, Mark>>>,
}

impl PaperExecutionEngine {
    pub async fn replay(
        &self,
        playbook: &Playbook,
        decisions: &[DecisionContext],
    ) -> ShadowMetrics;
}
```

#### 3.2 Decision context capture
```rust
// Capture during live trading for shadow replay
pub struct DecisionContext {
    pub timestamp: i64,
    pub tape: Vec<TapeRow>,
    pub cards: Vec<RecommendationCard>,
    pub queen_decision: QueenDecision,
    pub market_state: MarketSnapshot,
}
```

#### 3.3 Run dual replay
```rust
async fn run_shadow_replay(
    active_body: &str,
    candidate_body: &str,
    decision_history: &[DecisionContext],
) -> (ShadowMetrics, ShadowMetrics) {
    // Same marks, same venue rules for both
}
```

---

### Phase 4: Promotion Gate (Week 2-3)

#### 4.1 `TwoDimensionalGate` already exists — expose `decide()`
```rust
// src/agent/promotion_gate.rs
pub fn decide_promotion(
    active_metrics: &PromoMetrics,
    candidate_metrics: &PromoMetrics,
    config: &PromotionConfig,
) -> PromoteDecision;
```

#### 4.2 Metrics struct
```rust
pub struct PromoMetrics {
    pub expectancy: f64,
    pub max_drawdown: f64,
    pub win_rate: f64,
    pub trades: usize,
    pub brier: f64,
    pub samples: i64,
}
```

---

### Phase 5: BrainAnalyzer Review (Week 3)

#### 5.1 `BrainAnalyzer` already exists — add `review_candidate()`
```rust
// src/agent/playbook_review.rs
impl BrainAnalyzer {
    pub async fn review_candidate(
        &self,
        active_body: &str,
        candidate_body: &str,
        tape: &[TapeRow],
    ) -> Option<AnalyzedReview>;
}
```

#### 5.2 Deterministic combine (already in `combine_verdict`)

---

### Phase 6: CLI Integration (Week 3)

#### 6.1 `playbook evolve` command
```bash
# Flags
playbook evolve [--force] [--dry-run] [--trigger T1|T2|...]
```

#### 6.2 Output JSON for automation
```json
{
  "step": "EVALUATE|PROPOSE|SHADOW|PROMOTE|REVIEW|ACTIVATE|HOLD",
  "decision": "HOLD|NEW_VERSION|REGIME_SHIFT|REJECT|UNCERTAIN",
  "version": 2,
  "candidate_version": 3,
  "tape_summary": "...",
  "triggers": {...},
  "shadow_metrics": {...},
  "promotion": {...},
  "review": {...},
  "rationale": "...",
  "new_playbook_path": "docs/playbook/v3.md"
}
```

---

## File Structure

```
src/
├── bin/
│   └── playbook.rs              # + evolve subcommand
├── agent/
│   ├── evolution_runner.rs      # NEW: orchestrates full loop
│   ├── paper_engine.rs          # NEW/EXTRACTED: PaperExecutionEngine
│   ├── promotion_gate.rs        # EXISTING: TwoDimensionalGate (expose)
│   ├── playbook_review.rs       # EXISTING: build_tape, BrainAnalyzer (expose)
│   ├── memory.rs                # EXISTING: Playbook storage
│   └── levels.rs                # EXISTING: GateParams
```

---

## Dependencies to Verify

| Component | Status | Notes |
|-----------|--------|-------|
| `MarketApi` trait | ✅ | `exchange::types::MarketApi` |
| `PaperExecutionEngine` | ⚠️ | Exists in `evolution.rs` — extract |
| `TwoDimensionalGate` | ✅ | In `evolution.rs` — expose |
| `BrainAnalyzer` | ✅ | In `playbook_review.rs` — expose |
| `build_tape()` | ✅ | In `playbook_review.rs` — make public |
| `ChatTransport` | ✅ | `agent::brain::ChatTransport` |
| `Memory` playbook storage | ✅ | `agent::memory::Memory` |

---

## Testing Strategy

### Unit Tests
- [ ] `evaluate_playbook()` with mock tape
- [ ] `run_shadow_replay()` with synthetic decisions
- [ ] `TwoDimensionalGate.decide()` edge cases
- [ ] `BrainAnalyzer` with mocked model

### Integration Tests
- [ ] Full loop with paper trading history
- [ ] Shadow replay parity: live marks → paper replay = same results
- [ ] Promotion gate rejects when expectancy not improved
- [ ] BrainAnalyzer rejects when code guard removed

### Automation Test
- [ ] Dry-run automation: `playbook evolve --dry-run`
- [ ] Verify JSON output format
- [ ] Trigger manual evolution: `playbook evolve --trigger T1`

---

## Rollout

| Phase | Command | Gate |
|-------|---------|------|
| 1 | `playbook evolve --dry-run` | Logs only, no store/activate |
| 2 | `playbook evolve --force` | Runs full loop, stores candidate, requires manual activate |
| 3 | `playbook evolve` (auto) | Full auto with `AGENT_PLAYBOOK_AUTO_APPROVE=true` |

---

## Estimated Effort

| Phase | Files | Est. Days |
|-------|-------|-----------|
| 1. Core infrastructure | 2 new + 1 modify | 3 |
| 2. Tape & evaluation | 1 new + 1 modify | 3 |
| 3. Shadow replay | 1 new + 1 extract | 4 |
| 4. Promotion gate | 1 expose | 1 |
| 5. BrainAnalyzer | 1 expose | 1 |
| 6. CLI integration | 1 modify | 2 |
| **Testing** | | **4** |
| **Total** | | **~18 days** |

---

## Automation Integration

Once `playbook evolve` works, update automation:

```json
{
  "action": {
    "type": "shell",
    "command": "cd /home/thesdony/AutoBees && cargo run --release --bin playbook evolve -- --json"
  }
}
```

The shell command runs the full loop and outputs JSON for the automation to capture and notify.