## Problem Statement

The v26 playbook specifies a 0.5% stop distance floor ("A stop inside 0.5% of price does not qualify — one round trip is 15bp, a third of the risk in fees; skip the coin, never widen the stop to fit it"). However, the physical validation layer in `validate.rs` only enforces `COST_RATIO_FLOOR = 1.0` (one round trip = 15bp = 0.15% of price). This means:

- BTC/ETH/SOL/XRP stops at 0.20–0.40% pass validation but pay 0.39–0.74R in fees
- The playbook's 0.5% floor is prose, not code
- The validator admits trades the playbook explicitly rejects

## Solution

Add a `selection.stop_floor_pct` parameter to the playbook's parameter block (default 0.5 per v26), parse it in `levels.rs`, thread it through `GateParams`, and enforce it in `physical_validate` alongside the existing cost-ratio check. A stop must now satisfy BOTH:
1. `cost_ratio <= COST_RATIO_FLOOR` (stop ≥ 1 round trip)
2. `stop_distance_pct >= stop_floor_pct / 100` (stop ≥ playbook floor)

## User Stories

1. As a playbook author, I want the 0.5% stop floor in the playbook to be enforced by the validator, so that prose and code agree.

2. As a risk manager, I want the stop floor to be configurable per playbook version, so that v26 can use 0.5% while a future v27 could use 0.7% without code changes.

3. As a developer, I want the stop floor parameter to live in the same parameter block as `volume_bars` and `volume_ratio`, so that playbook activation carries all gates atomically.

4. As a reviewer, I want the veto card to show which floor was violated (cost-ratio or percentage), so that the rejection reason is unambiguous.

5. As an operator, I want the parameter block to accept `selection.stop_floor_pct: 0.5` (with `pct` suffix), so that the unit is explicit in the playbook body.

## Implementation Decisions

1. **Extend `GateParams` in `levels.rs`**: Add `stop_floor_pct: f64` field with default 0.5 (matching v26 prose). Parse `selection.stop_floor_pct` in `parse_gate_params` with bounds 0.01..=5.0 (1bp to 5%).

2. **Thread `GateParams` to physical validation**: The `physical_validate` function currently takes `risk: &RiskContext`. Add `gate: &GateParams` parameter (or thread through the existing `RiskContext` if preferred). The loop calls `physical_validate` from `loop.rs` — pass the parsed params there.

3. **Enforce in `physical_validate`**: After the existing cost-ratio check (lines 332-347), compute `stop_distance_pct = (mark - stop).abs() / mark`. Reject with a new `RejectReason::StopBelowFloor` if `stop_distance_pct < gate.stop_floor_pct / 100.0`.

4. **New `RejectReason` variant**: Add `StopBelowFloor` to `RejectReason` enum with code `"stop_below_floor"`. This is distinct from `CostTooHigh` so the veto card shows which gate failed.

5. **Parameter block syntax**: Accept `selection.stop_floor_pct: 0.5` (not `selection.stop_floor_pct: 0.005`). The parser divides by 100 internally. This matches the prose "0.5% of price".

6. **Backward compatibility**: If the parameter block lacks `selection.stop_floor_pct`, default to 0.5 (v26 value). Older playbooks without the parameter block get the default via `GateParams::default()`.

7. **Test coverage**: Add tests for:
   - Stop at exactly the floor passes
   - Stop below the floor fails with `StopBelowFloor`
   - Stop below cost-ratio floor but above percentage floor fails with `CostTooHigh`
   - Parameter parsing with valid/invalid values

## Testing Decisions

- **Unit tests in `levels.rs`**: Test `parse_gate_params` with `selection.stop_floor_pct` present, absent, out of bounds.
- **Unit tests in `validate.rs`**: Test `physical_validate` with stops at/below/above the floor, with/without cost-ratio violation.
- **Integration test**: Full cycle with a playbook body containing the parameter block, verify the gate params reach `physical_validate`.
- **Prior art**: Existing tests in `validate.rs` (lines 483-529) and `levels.rs` follow the same pattern — table-driven tests with a mock `VenueView` and `MarginView`.

## Out of Scope

- Changing `COST_RATIO_FLOOR` from 1.0 (that's a separate risk decision)
- Maker/taker fee differentiation in the cost model
- Dynamic floor based on volatility regime (that's a playbook prose change, not code)
- The 5m cross freshness gate (that's a selection-time gate, not a physical validation)
- Margin cap enforcement at 10× (already in config, not playbook parameters)

## Further Notes

The analysis shows the 0.5% floor is a compromise: it removes the worst offenders (would-be 0.25% stops) but still admits BTC/ETH/SOL/XRP at 0.39–0.61R cost/stop. The change doc's "Next measurement" item 3 explicitly calls for wiring the floor into `validate.rs` as a refusal once 20 live trades confirm the cost arithmetic. This spec implements that item.

The `GateParams` struct is already passed to `reclaim_confirmed` and `breakdown_confirmed` — adding `stop_floor_pct` there keeps all playbook-carried numbers in one place. The loop in `loop.rs` (around line 1568) already calls `parse_gate_params` and has the params available when it calls `physical_validate`.