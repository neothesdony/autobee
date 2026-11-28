# 🤖 Adaptive Override-Focused + Auto-Learn Plan

**Project**: AutoBees  
**Version**: 1.0 (Adaptive Override Mechanim)  
**Author**: AI Agent  
**Created**: 2026-11-28  
**Status**: 🟡 Planning Phase  

---

## 🎯 Goal

Implement an adaptive, self-learning Queen Override mechanism that:
- Enables high-conviction trades beyond strict CORE RULE 12 floor thresholds
- Learns from each cycle's outcomes to optimize parameters automatically
- Maintains capital preservation (safety-first)
- Increases profitable trade frequency over time
- Provides full auditability and transparency

**Expected Outcome**: After 100+ cycles, system self-optimizes toward:
- Override win rate: ≥60%
- Admit win rate: ≥65%
- Confidence calibration error: ≤15%
- Positive system P&L over 100+ cycles

---

## 📅 Phase Timeline

| Phase | Duration | Focus | Deliverable |
|-------|----------|-------|-------------|
| **Phase 1**: Foundation | Weeks 1-2 | Setup, schema, data collection | Tracking infrastructure live |
| **Phase 2**: Learning Engine | Weeks 2-3 | Pattern analysis, calibration | Learning engine operational |
| **Phase 3**: Adaptive Parameters | Weeks 3-4 | Auto-adjustments, tuning | Parameter optimization |
| **Phase 4**: Refinement | Weeks 4-5 | KPI monitoring, fine-tuning | Stabilized learning |
| **Phase 5**: Sustain | Ongoing | Continuous learning, monitoring | System self-optimizes |

---

## 🏗️ Phase 1: Foundation (Weeks 1-2)

### 1.1 Database Schema Updates
**Task**: Add columns for outcome tracking
- [ ] Add `outcome_pct REAL` to `queen_thesis` table
- [ ] Add `thesis_correct BOOLEAN` to `queen_thesis` table
- [ ] Add `position_size_pct REAL` to `queen_thesis` table
- [ ] Add `time_to_fill INTEGER` to `queen_thesis` table
- [ ] Create migration script: `db/migrations/20261128_add_outcome_tracking.sql`

**File**: `src/db.rs` — modify migration at line ~229 area  
**Code**: `add_column_if_missing(conn, "queen_thesis", "outcome_pct", "REAL")?;` etc.

### 1.2 Configuration Updates
**Task**: Add adaptive learning env vars
- [ ] Add to `.env.example`:
  ```
  ADAPTIVE_LEARNING_ENABLED=true
  ADAPTIVE_LEARNING_CYCLES_BETWEEN_ADJUSTMENTS=25
  ADAPTIVE_MIN_CYCLES_BEFORE_ADJUST=50
  ADAPTIVE_OVERRIDE_WIN_RATE_TARGET=0.60
  ADAPTIVE_ADMIT_WIN_RATE_TARGET=0.65
  ADAPTIVE_TRACK_OUTCOMES=true
  ```
- [ ] Add to `src/config.rs` parsing for new vars
- [ ] Update `src/agent/loop.rs` to read new config vars

**File**: `.env.example` lines after 199  
**File**: `src/config.rs` lines 430-444 area

### 1.3 Queen Prompt Enhancement
**Task**: Update Queen's override evaluation prompt
- [ ] Create `queen_override_prompt_enhanced.md` with learning-aware section
- [ ] Include confidence calibration guidance
- [ ] Include pattern documentation requirements
- [ ] Integrate into Queen's decision flow

**File**: Create `queen_override_prompt_enhanced.md`  
**Integrate into**: Queen's decision prompt flow in `src/agent/`

### 1.4 Learning Engine Skeleton
**Task**: Create basic learning data structures
- [ ] Define data classes for pattern tracking
- [ ] Create `learning_engine.rs` skeleton
- [ ] Implement basic pattern counting (override wins/losses by pattern type)
- [ ] Set up database query helpers for learning data

**File**: `src/agent/learning_engine.rs` (NEW)  
**Dependencies**: `sqlite3` queries from existing `memory.rs` patterns

### 1.4 Cycle Data Collection
**Task**: Ensure every cycle records required data
- [ ] Verify `floor_decision` is always recorded (Admit/Reject/Override)
- [ ] Verify `floor_reason` is always populated (REQUIRED for Override)
- [ ] Verify `confidence` is always in 0.0–1.0 range
- [ ] Add `outcome_pct` tracking when trade fills (NULL if not filled yet)

**File**: `src/agent/memory.rs` — thesis insertion area (lines 556-575)  
**File**: `src/agent/execute.rs` — post-fill thesis update area

---

## 🧠 Phase 2: Learning Engine (Weeks 2-3)

### 2.1 Pattern Analysis Implementation
**Task**: Implement correlation analysis between patterns and outcomes
- [ ] Track Override win/loss by technical pattern:
  - RSI extremes (oversold <30, overbought >70)
  - ATR expanding/contracting
  - Volume spike detection
  - Timeframe confluence (1h+4h+1d)
- [ ] Track Admit win/loss by cost/stop combinations
- [ ] Track Reject missed opportunities (coins later would have been profitable)

**File**: `src/agent/learning_engine.rs` — core analysis module  
**Data**: Queries from `memory.rs` and `memory.rs` thesis table

### 2.2 Confidence Calibration
**Task**: Map Queen's confidence to actual win rates
- [ ] After each cycle, record: `confidence_assigned` vs `outcome_pct`
- [ ] After 50+ cycles, compute: "Queen's confidence 0.7 = X% actual win rate"
- [ ] Implement calibration plot/data for review
- [ ] Set up automated calibration report generation

**File**: `src/agent/learning_engine.rs` — calibration module  
**Output**: `learning_reports/calibration_report.md` (generated every 25 cycles)

### 2.3 Override Win Rate Tracking
**Task**: Monitor Override effectiveness
- [ ] Track: (Successful Overrides / Total Overrides) × 100
- [ ] Track win rate by Override reason category (technical vs fundamental vs confluence)
- [ ] Compare against target: ADAPTIVE_OVERRIDE_WIN_RATE_TARGET (0.60)
- [ ] Generate flag if win rate drops below 55% for 3 consecutive adjustment cycles

**File**: `src/agent/learning_engine.rs` — override metrics  
**Report**: `learning_reports/override_win_rate_report.md`

### 2.3 Admit Win Rate Tracking
**Task**: Monitor standard Admit effectiveness
- [ ] Track: (Successful Admits / Total Admits) × 100
- [ ] Compare against target: ADAPTIVE_ADMIT_WIN_RATE_TARGET (0.65)
- [ ] Generate adjustment recommendations if below 55%

**File**: `src/agent/learning_engine.rs` — admit metrics  
**Report**: `learning_reports/admit_win_rate_report.md`

### 2.4 Learning Report Generation
**Task**: Create automated reporting
- [ ] Create `learning_reports/` directory structure
- [ ] Implement report generation every 25 cycles
- [ ] Reports include:
  - Override win rate + target comparison
  - Admit win rate + target comparison
  - Confidence calibration table
  - Parameter adjustment proposals
  - Market regime note (if structurally changed)
- [ ] Save reports as markdown files for human review

**File**: `src/agent/learning_engine.rs` — report generation  
**Directory**: `learning_reports/` (NEW)  
**First report**: `learning_reports/cycle_0025_learning_report.md`

---

## ⚙️ Phase 3: Adaptive Parameters (Weeks 3-4)

### 3.1 Parameter Adjustment Logic
**Task**: Implement adaptive adjustment engine
- [ ] After every 25 cycles (or ADAPTIVE_LEARNING_CYCLES_BETWEEN_ADJUSTMENTS), evaluate:
  - Override win rate vs target (0.60)
  - Admit win rate vs target (0.65)
  - Confidence calibration error
  - Minimum trade count requirements (20+ Admits, 20+ Overrides)
- [ ] If criteria met, propose parameter changes:
  - `stop_threshold`: 0.5% → 0.48% / 0.52% (adjust ±0.02% max per cycle)
  - `cost_threshold`: 0.30R → 0.33R / 0.28R (adjust ±0.03R max per cycle)
  - `override_frequency_target`: 15% → 18% / 12% (adjust ±3% max)
- [ ] Require human acceptance/rejection of proposals
- [ ] Apply accepted changes at next adjustment cycle

**File**: `src/agent/adaptive_parameters.rs` (NEW)  
**Integration**: `src/agent/loop.rs` — adjustment check area (every 25 cycles)  
**Config**: Read from `ADAPTIVE_*` env vars

### 3.2 Adjustment Proposal Format
**Task**: Standardize proposal format
- [ ] Each proposal includes:
  - Parameter name current value
  - Proposed new value
  - Rationale (data-driven: "Override win rate 62% > target 60%, propose stop 0.5%→0.48%")
  - Expected impact (estimated change in admit/override counts)
  - Risk flag (if change might decrease win rate)
- [ ] Human review interface (simple yes/no/reject with comment)

**File**: `learning_reports/parameter_proposal_0025.md` (sample format)  
**Example**:
```
## Parameter Proposal #1 (Cycle 25)

**Parameter**: stop_threshold
**Current**: 0.5%
**Proposed**: 0.48%
**Rationale**: Override win rate 62% > target 60%; Admit win rate 58% — lowering stop enables more trades while maintaining safety
**Expected Impact**: +2 Admits/cycle, +1 Override/cycle
**Risk Flag**: LOW (win rate trending positive)
**Human Decision**: ☐ Accept ☐ Reject ☐ Modify
```

### 3.3 Change Magnitude Limits
**Task**: Prevent overfitting with drastic changes
- [ ] Max 0.05% stop threshold change per adjustment cycle
- [ ] Max 0.03R cost threshold change per adjustment cycle
- [ ] Max 3% override frequency target change per adjustment cycle
- [ ] If proposed change exceeds limits, clip to maximum allowed
- [ ] Log clipped change with explanation

**File**: `src/agent/adaptive_parameters.rs` — magnitude clamping  
**Code**: `max_change = 0.05` for stop, `max_change = 0.03` for cost, etc.

### 3.4 Cooling-Off & Reversion
**Task**: Safeguards against bad adjustments
- [ ] If 3 consecutive parameter adjustments cause win rate to drop:
  - Pause learning for 25 cycles
  - Revert to previous parameters
  - Generate "learning pause" report
  - Log reason for pause
- [ ] If win rate recovers within pause, resume learning
- [ ] If win rate does not recover, flag for manual review

**File**: `src/agent/adaptive_parameters.rs` — cooling-off logic  
**Report**: `learning_reports/circuit_breaker_0050.md` (sample)

---

## 📊 Phase 4: Refinement (Weeks 4-5)

### 4.1 KPI Monitoring Dashboard
**Task**: Create monitoring metrics
- [ ] Track these KPIs every cycle:
  - Override win rate (target ≥60%)
  - Admit win rate (target ≥65%)
  - Confidence calibration error (target ≤15%)
  - System P&L (cumulative)
  - Max drawdown (target ≤20%)
  - Capital preservation status
- [ ] Generate real-time dashboard data
- [ ] Create summary report after 100 cycles

**File**: `src/agent/kpi_monitor.rs` (NEW) or integrate into existing metrics  
**Output**: `learning_reports/kpi_dashboard_*.md` files

### 4.2 Learning Validation
**Task**: Validate learning is actually improving outcomes
- [ ] Compare first 50 cycles vs cycles 51-100:
  - Did win rates improve?
  - Did parameter adjustments help or hurt?
  - Is calibration more accurate?
- [ ] Document findings in `learning_reports/validation_0100.md`
- [ ] If learning not improving, pause auto-adjustment and review

**File**: `src/agent/learning_engine.rs` — validation module  
**Report**: `learning_reports/validation_0100.md`

### 4.3 Queen Confidence Crosstalk Study
**Task**: Analyze Queen's confidence calibration over time
- [ ] Plot: Queen's confidence assignments vs actual outcomes
- [ ] After 100+ cycles, compute calibration curve
- [ ] If systematic over/under-confidence detected:
  - Implement confidence recalibration factor
  - Update Queen prompt to encourage honest confidence
  - Document in `learning_reports/confidence_calibration_0100.md`

**File**: `src/agent/learning_engine.rs` — calibration study  
**Output**: `learning_reports/confidence_calibration_0100.md`

### 4.4 Parameter Fine-Tuning
**Task**: Fine-tune based on learned data
- [ ] After 100+ cycles, finalize parameter settings:
  - Optimal stop_threshold
  - Optimal cost_threshold
  - Optimal override_frequency_target
  - Optimal min_confidence_for_override (implicit)
- [ ] These become the "baseline" parameters for ongoing operation
- [ ] Learning continues but with smaller adjustments (every 50 cycles instead of 25)

**File**: `src/agent/adaptive_parameters.rs` — finalization  
**Output**: `learning_reports/final_parameters_0100.md`

---

## 🔄 Phase 5: Sustain (Ongoing)

### 5.1 Continuous Learning
**Task**: Keep system adapting to changing markets
- [ ] Learning engine runs every 25 cycles
- [ ] Parameters adjust within magnitude limits
- [ ] Circuit breaker protects against bad adjustments
- [ ] Market regime detection notes structural changes
- [ ] Annual (or every 200 cycles) comprehensive review

**File**: `src/agent/adaptive_parameters.rs` — ongoing loop  
**Trigger**: Every 25 cycles via `ADAPTIVE_LEARNING_CYCLES_BETWEEN_ADJUSTMENTS`

### 5.2 Parameter Drift Monitoring
**Task**: Monitor if parameters need re-baselining
- [ ] Every 200 cycles: check if original parameter ranges still valid
- [ ] If market structure changed (high vol period, regime shift):
  - Pause auto-adjustment
  - Manual review
  - Re-baseline parameters from scratch
  - Resume learning with new baseline

**File**: `src/agent/adaptive_parameters.rs` — drift detection  
**Trigger**: Every 200 cycles

### 5.3 Annual Comprehensive Review
**Task**: Yearly system health check
- [ ] Review 365 days of learning data
- [ ] Evaluate: Is the system achieving goals?
- [ ] Update targets if needed (override win rate 60% → 65% if system consistently exceeds)
- [ ] Reset learning if needed (restart from cycle 0 with new baseline)
- [ ] Document year-end review in `learning_reports/year_end_0125.md`

**File**: Annual task — not code, process

---

## 📋 Deliverables Checklist

### ✅ Code Changes
- [ ] `src/db.rs` — migration for outcome tracking columns
- [ ] `.env.example` — adaptive learning env vars
- [ ] `src/config.rs` — new config parsing
- [ ] `src/agent/learning_engine.rs` — NEW: core learning engine
- [ ] `src/agent/adaptive_parameters.rs` — NEW: parameter adjustment
- [ ] `src/agent/kpi_monitor.rs` — NEW: KPI monitoring (optional)
- [ ] Queen prompt enhancement with learning-aware section
- [ ] Cycle data collection verification (outcome_pct tracking)

### ✅ Database Changes
- [ ] Migration: add `outcome_pct REAL` to `queen_thesis`
- [ ] Migration: add `thesis_correct BOOLEAN` to `queen_thesis`
- [ ] Migration: add `position_size_pct REAL` to `queen_thesis`
- [ ] Migration: add `time_to_fill INTEGER` to `queen_thesis`

### ✅ Report Infrastructure
- [ ] `learning_reports/` directory created
- [ ] Report templates designed (override win rate, admit win rate, calibration, parameter proposals)
- [ ] Automated report generation every 25 cycles
- [ ] First report: `learning_reports/cycle_0025_learning_report.md`

### ✅ Testing & Validation
- [ ] Test 1: Database migration runs without data loss
- [ ] Test 2: Outcome tracking records NULL when trade not filled
- [ ] Test 3: Config parsing for all new env vars
- [ ] Test 4: Learning engine basic pattern counting
- [ ] Test 5: Parameter adjustment proposal format
- [ ] Test 6: Circuit breaker triggers on 3 bad adjustments
- [ ] Test 7: Report generation outputs valid markdown

### ✅ Documentation
- [ ] `ADAPTIVE_OVERRIDE_PLAN.md` (this file)
- [ ] `learning_reports/` report templates
- [ ] Queen prompt enhancement documentation
- [ ] User guide for reviewing learning reports
- [ ] How to accept/reject parameter adjustments

### ✅ Deployment
- [ ] Migration script applied to production database
- [ ] New env vars added to runtime configuration
- [ ] Queen prompt updated and deployed
- [ ] System runs 50+ cycles before first parameter adjustment
- [ ] Learning reports accessible via dashboard or file system

---

## 📅 Suggested Rollout Schedule

| Week | Milestone |
|------|-----------|
| **Week 1** | Phase 1 start: DB migration, config, Queen prompt |
| **Week 2** | Phase 1 complete: Learning engine skeleton, data collection starts |
| **Week 3** | Phase 2 start: Pattern analysis, confidence calibration |
| **Week 4** | Phase 2 complete + Phase 3 start: Parameter adjustment logic |
| **Week 5** | Phase 3 complete + Phase 4 start: KPI monitoring, validation |
| **Week 5-6** | Phase 4 complete: First full learning report (cycle 50) |
| **Week 6+** | Phase 5 sustain: Continuous learning, monitoring |

**Total time to first meaningful learning**: 50 cycles  
**Total time to stabilized learning**: 100-150 cycles  
**Total time to parameter optimization**: 100+ cycles

---

## ⚠️ Risk Assessment

| Risk | Likelihood | Impact | Mitigation |
|------|------------|--------|------------|
| **Overfitting to noisy data** | Medium | System makes poor parameter changes | Minimum 50 cycles before adjustment; change magnitude limits |
| **Confidence mis-calibration** | High (initially) | Queen's confidence doesn't match actual win rates | Confidence calibration tracked; after 50+ cycles, system learns actual mapping |
| **Circuit breaker too aggressive** | Low | Learning pauses too often, system stagnates | Cooling-off period: 25 cycles; only triggers after 3 consecutive bad adjustments |
| **Parameter drift from market regime change** | Medium | System optimizing for old market conditions | Market regime detection every 200 cycles; annual re-baselining |
| **Human review fatigue** | Medium | Operator stops reviewing parameter proposals | Automated accept/reject with comments; proposals become recommended vs required over time |
| **Insufficient trade count for learning** | Medium | Not enough Admits/Overrides to detect patterns | Track trade count; if <20 Admits or <20 Overrides after 50 cycles, extend learning phase before adjusting |

---

## 🎯 Success Criteria

| Metric | Target | Measurement |
|--------|--------|-------------|
| **System runtime before first adjustment** | ≥50 cycles | Clock cycle count |
| **Override win rate after 100 cycles** | ≥60% | (Successful Overrides / Total Overrides) × 100 |
| **Admit win rate after 100 cycles** | ≥65% | (Successful Admits / Total Admits) × 100 |
| **Confidence calibration error after 100 cycles** | ≤15% | |Actual win rate - Queen's confidence| averaged |
| **Parameter adjustments accepted** | ≤70% of proposed | (Accepted / Proposed) × 100 |
| **System P&L positive over 100 cycles** | Positive sum | All trade P&L summed |
| **Max drawdown under 20%** | ≤20% | Peak-to-trough equity decline |

**If all success criteria met within 100-150 cycles**: System considered successfully implemented and ready for ongoing sustain mode.

---

## 🙋‍♂️ Next Steps

1. **Approve plan** — review this document and confirm Go/No-Go
2. **Assign implementation owner** — who codes the Rust changes?
3. **Set timeline** — confirm week-by-week schedule
4. **Database migration** — apply schema changes to production
5. **Configure env vars** — add adaptive learning settings
6. **Run 50 cycles** — collect learning data
7. **Review first learning report** — decide on parameter adjustments
8. **Iterate** — continue through Phase 4, reach stabilization

---

**This plan provides a structured, safe pathway to implementing adaptive Queen Override learning without risking capital or system stability. The key safeguards (minimum 50 cycles before adjustment, magnitude limits, circuit breaker) ensure the system learns gradually and only improves—not degrades—trading outcomes.**

---