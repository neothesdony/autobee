# Playbook System

The playbook is the versioned process document the Queen follows. It encodes the trading strategy in a structured format that both the Queen (via prompt) and the code (via gate parameters) can read.

## Playbook Format

Each playbook version is a Markdown file with **five required sections**:

```markdown
## edge_thesis
Narrative description of where the edge comes from. Market regimes, structural patterns, 
flow dynamics, news catalysts. The Queen reads this to understand the "why".

## risk_model
How risk is quantified and managed. Position sizing logic, stop methodology, 
correlation handling, portfolio-level limits, drawdown controls.

## selection
Which coins to trade and when. Volume filters, structure requirements, 
trigger conditions, timeframe preferences, universe construction.

## invalidation
What proves the thesis wrong. Structure breaks, flow reversals, news events, 
time stops, correlation shifts. One per edge thesis.

## tool_preferences
Which tools the Queen should prioritize and how to interpret them.
Market tool params, indicator settings, news weighting, evidence hierarchy.
```

### Parameter Block (Code-Readable)

At the top of the playbook body, a YAML-like block carries **gate numbers** the code enforces:

```markdown
---
selection.volume_bars: 20
selection.volume_ratio: 1.5
selection.reclaim_bars: 12
risk.max_positions: 10
risk.cost_ratio_max: 0.35
risk.stop_distance_min_pct: 0.5
evolution.evolve_trades: 50
evolution.shadow_trades: 25
---
```

The Queen **must** keep this block consistent with her prose. The code reads these keys directly via `levels::GateParams`.

## Versioning

- Playbooks are **immutable** once written
- Versions are sequential integers (v1, v2, v3...)
- Only **one active** playbook per mode at a time
- Stored in SQLite (`playbook_version` table) and exported to `docs/playbook/v{N}.md`

## Evolution Loop

```
┌─────────────────────────────────────────────────────────────────┐
│                    PLAYBOOK EVOLUTION                           │
├─────────────────────────────────────────────────────────────────┤
│                                                                 │
│  1. CADENCE CHECK                                               │
│     Every AGENT_EVOLVE_TRADES (default 50) trades              │
│     OR supersedure triggered by Brier degradation              │
│                                                                 │
│  2. PROPOSAL                                                    │
│     Queen proposes new version via propose_playbook()          │
│     OR owner writes candidate manually                         │
│     → Saved as INACTIVE version in DB                          │
│                                                                 │
│  3. SHADOW REPLAY (A/B)                                         │
│     ┌─────────────────────────────────────────────────────┐    │
│     │ Active playbook  ──► PaperExecutionEngine ──► Metrics│    │
│     │ Candidate playbook ──► PaperExecutionEngine ──► Metrics│    │
│     │ Same marks, same venue rules (ADR-0006)             │    │
│     └─────────────────────────────────────────────────────┘    │
│     Window length: AGENT_SHADOW_TRADES (default 25)          │
│                                                                 │
│  4. PROMOTION GATE (Two-Dimensional)                            │
│     ┌─────────────────────────────────────────────────────┐    │
│     │ Expectancy: candidate > active + threshold          │    │
│     │ Drawdown: candidate < active + threshold            │    │
│     │ Both must pass (ADR-0005)                           │    │
│     └─────────────────────────────────────────────────────┘    │
│     Min trades for candidate: AGENT_EVOLVE_MIN_TRADES (10)  │
│     Min samples for supersedure: AGENT_SUPERSEDE_MIN_SAMPLES (5)│
│                                                                 │
│  5. REVIEW (Optional)                                           │
│     If AGENT_PLAYBOOK_REVIEW=true:                             │
│     BrainAnalyzer evaluates candidate against tape            │
│     → Verdict: approve / reject / uncertain                    │
│     Owner makes final decision                                 │
│                                                                 │
│  6. ACTIVATION                                                  │
│     Owner approves via /control/playbook/approve              │
│     OR AGENT_PLAYBOOK_AUTO_APPROVE=true (immediate)           │
│     → Candidate becomes ACTIVE                                 │
│     → Exported to docs/playbook/v{N}.md                       │
│     → Shadow window abandoned                                  │
│     → Audit trail written                                      │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘
```

## Gate Parameters (Code-Enforced)

The `levels::GateParams` struct carries these thresholds (from playbook + config):

```rust
pub struct GateParams {
    // Selection
    pub volume_bars: usize,           // Bars for volume baseline
    pub volume_ratio: Decimal,        // Current vol / baseline
    pub reclaim_bars: usize,          // Bars for 15m reclaim check
    
    // Risk
    pub max_positions: usize,
    pub cost_ratio_max: Decimal,      // Round-trip cost / distance-to-stop
    pub stop_distance_min_pct: Decimal, // Floor veto threshold (0.5%)
    
    // Evolution
    pub evolve_trades: usize,
    pub shadow_trades: usize,
    pub supersede_brier: f64,
    pub evolve_min_trades: u64,
    pub supersede_min_samples: i64,
    
    // Perception
    pub perception_gate: f64,
    pub perception_coins: usize,
    pub perception_headlines: usize,
    
    // Other
    pub min_profit_r: f64,
    pub stale_bars: u64,
    pub protect_min_atr: f64,
    pub protect_min_pct: f64,
}
```

## Promotion Gate (Two-Dimensional)

From ADR-0005, the `TwoDimensionalGate` implements:

```rust
fn decide(&self, metrics: &PromoMetrics) -> PromoteDecision {
    // 1. Candidate must have minimum trades
    if metrics.candidate_trades < config.evolve_min_trades {
        return PromoteDecision::Inconclusive;
    }
    
    // 2. Expectancy gate: candidate > active
    let expectancy_edge = metrics.candidate_expectancy - metrics.active_expectancy;
    if expectancy_edge <= 0.0 {
        return PromoteDecision::Reject("expectancy not improved");
    }
    
    // 3. Drawdown gate: candidate <= active + buffer
    let drawdown_degradation = metrics.candidate_drawdown - metrics.active_drawdown;
    if drawdown_degradation > 0.02 { // 2% buffer
        return PromoteDecision::Reject("drawdown degraded");
    }
    
    // 4. Supersedure check (measured degradation of active)
    if metrics.active_brier > config.supersede_brier 
        && metrics.active_samples >= config.supersede_min_samples {
        // Forced proposal, lower bar
        return PromoteDecision::Promote;
    }
    
    PromoteDecision::Promote
}
```

Future: `CalibrationAwareGate` when sample size permits (adds Brier/calibration dimension).

## Shadow Replay (ADR-0006)

**Critical**: Shadow replay uses `PaperExecutionEngine` — the **identical** execution logic as paper mode.

```rust
// EvolutionEngineImpl
async fn run_shadow(&mut self, candidate: &Playbook) {
    let paper_engine = PaperExecutionEngine::new(
        config.sim_fee_bps,
        config.sim_slip_bps,
        // ... same config as live paper mode
    );
    
    // Replay each decision under candidate playbook
    for decision in decisions {
        let result = paper_engine.execute(&decision, &ctx).await;
        // Accumulate metrics
    }
}
```

This guarantees **paper ↔ live parity**: a candidate that wins in shadow will behave identically when promoted to live.

## Playbook Review

When `AGENT_PLAYBOOK_REVIEW=true` (default), each candidate is analyzed before owner decision:

1. **BrainAnalyzer** (deep model) reads candidate + active playbook + tape
2. Tape: recent decisions under active playbook (AGENT_PLAYBOOK_REVIEW_COINS coins)
3. Output: verdict (approve/reject/uncertain) + summary + findings
4. Owner sees review on dashboard, decides via approve/reject endpoints

Review deadline: `AGENT_PLAYBOOK_REVIEW_DEADLINE_MS` (default 60s). Timeout = `uncertain`.

## Owner Override

Owner can:
- **Approve** any newer inactive version (even without review)
- **Reject** with reason (recorded in audit)
- **Write candidate manually** (saved as inactive, enters shadow)

Auto-approve (`AGENT_PLAYBOOK_AUTO_APPROVE=true`): Queen's proposals activate immediately after shadow window closes (bypasses owner). Set `false` to require manual approval.

## Audit Trail

Every playbook action is recorded:

```sql
-- playbook_audit table
version | actor  | action      | reason                    | created_at
--------|--------|-------------|---------------------------|-----------
7       | owner  | proposed    | (queen proposal)          | 1700000000
7       | owner  | approved    | owner approved after review| 1700000100
8       | queen  | proposed    | queen proposal at cadence  | 1700001000
8       | owner  | rejected    | the edit cuts a guard     | 1700001100
```

## Current Playbook (Example: v28)

See `docs/playbook/v28.md` for the active version. Key parameters:

```markdown
---
selection.volume_bars: 20
selection.volume_ratio: 1.5
selection.reclaim_bars: 12
risk.max_positions: 10
risk.cost_ratio_max: 0.35
risk.stop_distance_min_pct: 0.5
evolution.evolve_trades: 50
evolution.shadow_trades: 25
evolution.supersede_brier: 0.35
evolution.supersede_min_samples: 5
perception.gate: 0.5
perception.coins: 6
perception.headlines: 12
---
```

## Managing Playbooks

### View Active

```bash
# Via API
curl http://localhost/snapshot | jq .playbook_version

# Via CLI
cargo run --release --bin playbook current
```

### List Versions

```bash
cargo run --release --bin playbook list
```

### Export

```bash
cargo run --release --bin playbook export 7
# Writes to PLAYBOOK_EXPORT_DIR/v7.md
```

### Propose New (Queen)

Triggered automatically at cadence. To force:

```bash
# Not directly exposed; Queen proposes in cycle
# Or manually insert via SQL:
sqlite3 data/autobees.sqlite "
INSERT INTO playbook_version (version, body, reason, created_at, active)
VALUES (9, '...', 'manual proposal', strftime('%s','now'), 0);
"
```

### Approve/Reject via API

```bash
# Approve
curl -X POST -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"version": 8}' \
  http://localhost/control/playbook/approve

# Reject
curl -X POST -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"version": 8, "reason": "cuts a guard"}' \
  http://localhost/control/playbook/reject
```

## Best Practices

1. **Keep prose under 500 words** (parameter block doesn't count)
2. **Parameter block must match prose** — code reads block, Queen reads both
3. **One edge thesis per playbook** — focus beats breadth
4. **Invalidation must be specific** — "structure breaks" not "market turns"
5. **Tool preferences guide, don't constrain** — Queen holds against cards
6. **Version incrementally** — small changes easier to evaluate in shadow
7. **Review every candidate** — even auto-approve logs review for audit

## Migration Between Versions

When promoting vN → vN+1:
- Open positions keep their original thesis/invalidation
- New positions use vN+1 rules
- Guard continues enforcing stops from vN
- No automatic rebalancing — Queen decides on next cycle

## Troubleshooting

| Issue | Check |
|-------|-------|
| Candidate stuck in shadow | `AGENT_SHADOW_TRADES` trades not reached; check `shadow_trades` in snapshot |
| Promotion rejected | Check expectancy/drawdown in `PromoMetrics` (logged at window close) |
| Review timeout | Increase `AGENT_PLAYBOOK_REVIEW_DEADLINE_MS` or check model latency |
| Auto-approve not working | Verify `AGENT_PLAYBOOK_AUTO_APPROVE=true` and shadow window closed |
| Parameter block ignored | Ensure keys match `GateParams` exactly (snake_case, same nesting) |