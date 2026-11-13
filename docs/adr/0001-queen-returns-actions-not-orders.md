# The Queen returns actions, never orders

Status: accepted. Recorded retrospectively on 2026-11-14, describing behaviour shipped earlier.

Context: the Queen is a language model, and a model with an `order` tool would bypass every check
that protects the account. The decision layer therefore has no order tool at all — the name is kept
only so that requesting it returns an explicit refusal — and the Queen's only output is a list of
actions plus a rationale.

Every action then passes schema validation, physical validation, the evidence gates and the exit
floor before the executor sees it. A model turn is recorded before anything executes, which is what
makes replay possible.

## Consequences

The Queen can be wrong about market direction at no cost to the account's invariants; she cannot be
wrong about sizing, stops, or venue state. It also means a bug in validation is a trading incident,
not a rendering bug, which is why those stages carry their own tests.

Any future "let the model place a simple order directly" proposal re-opens this ADR.
