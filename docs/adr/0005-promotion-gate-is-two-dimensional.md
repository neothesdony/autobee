# The promotion gate is two-dimensional

Status: accepted. Decided 2026-11-14, describing behaviour already shipped and amending the design.

Context: the design promised a promotion comparison over four numbers — expectancy, calibration
delta, selectivity, max drawdown. The code computes two. `build_promo_metrics` hardcodes
`calibration_delta` and `selectivity_delta` to zero and `promote` never reads them, so today a
candidate is judged on expectancy net of fees, a drawdown tolerance of 25% of account equity, and a
refusal to promote a candidate that never traded.

The question was whether to implement the missing two or to narrow the promise. Implementing them
would have meant this: over a 25-decision window a calibration delta compares two handfuls of
confidence samples, which is noise wearing a decimal point, and "selectivity" has no definition in the
code — it would have to be invented at the moment of measurement, which is how a gate ends up
measuring whatever the last candidate happened to do.

## Decision

The gate stays two-dimensional. Expectancy must beat the incumbent; drawdown must stay inside the
tolerance; a candidate that never traded cannot win regardless of how good its zero looks.

The sample is protected by the trade-count floor, not by the window length: `AGENT_SHADOW_TRADES`
counts *decisions*, and a quiet window can contain two trades while a busy one contains thirty.
Anyone reading "25" as a sample size is reading the wrong number.

## Consequences

A candidate can be promoted on an expectancy edge that a calibration-aware gate would have questioned.
That exposure is accepted and bounded: the edge-edit rule still requires a same-window win for the
highest-stakes kind of change, and the owner can reject any proposal outright.

Expect "add calibration delta to the promotion gate" to be proposed again whenever the gate is read
fresh. The answer is this ADR: not until there is a sample size at which it means something.
