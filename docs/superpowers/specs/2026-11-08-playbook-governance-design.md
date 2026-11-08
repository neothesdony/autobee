# Playbook Governance and Risk Contract — Design

**Date:** 2026-11-08
**Status:** Approved for planning (the 2026-11-08 analysis and the owner's
instruction to plan the fixes are the approval input).
**Scope owner:** the operator.

## Intent

The Queen's playbook is currently the highest-authority text in the system
prompt, but almost none of its risk, sizing, leverage, stop, or correlation
claims are enforced by code. The one Queen-authored version (v2) was
auto-approved after 1/25 shadow decisions and silently reverted the owner's
"missing news is neutral" decision. The shadow gate is bypassed, the proposal
path activates unvalidated LLM text, and the sizing multiplier can double a
2-channel trade because the model and the code disagree on the channel count.

This change makes the core rules authoritative, moves the hard constraints
into code, validates and audits every playbook version, and restores the
shadow gate.

## Goals

1. The core rules are the contract; the playbook is subordinate and may not
   contradict them.
2. Every `open`/`add` carries a stop, and risk at the stop is computed at
   entry and capped (default 1% of equity).
3. One sizing authority: the Queen's `size_usd` is final, subject only to the
   risk cap and the venue floor. No hidden quorum multiplier.
4. Funding is not a quorum channel; it is a sizing/telemetry input.
5. Leverage is clamped to 20x in code, not only in prose.
6. Queen proposals require a completed shadow window; auto-approve is not a
   path to activation for Queen-authored versions.
7. Playbook versions are immutable, audited, and exported to a tracked path;
   owner activation goes through one journaling command.
8. The request budget reserves room for the base prompt, tool schemas, and
   messages, so the memory pack cannot overflow the model context.

## Non-goals

- A correlation/exposure cap (separate plan; needs a correlation model).
- Unifying the cycle and worker spend ledgers (separate plan; the worker
  deltas are concurrent and currently overcount).
- Changing the strategy thesis, the watchlist, or the venue.
- Enabling live trading.

## Constraints

- Rust 2024 edition, `rust-version = "1.85"`.
- No new dependencies. Use `rust_decimal`, `rusqlite`, `serde`, `tokio`.
- `data/` and `.env` are gitignored. Tests are local and gitignored
  (`/tests/`); commit only `src/` and `docs/`.
- Existing public interfaces stay where possible; call sites and local tests
  are updated together.
- Defaults: `AGENT_MAX_RISK_PCT=0.01`, `MAX_LEVERAGE=20`,
  `AGENT_REQUEST_TOKENS=8000`.

## Approaches considered

**A. Prompt-only tightening.** Rewrite the playbook and core prompt so they
agree. Rejected: the model already chooses the playbook over the core rules
(65 post-v6 holds cite "playbook requires"); text has no enforcement.

**B. Code-contract-first.** Move the hard constraints into `validate.rs` and a
new `risk.rs`; validate the playbook before it can be stored or activated;
make versions immutable and audited; gate Queen proposals behind the shadow
window. Chosen.

**C. Replace the playbook with a config file.** Rejected: loses the owner's
narrative and the Queen's proposal mechanism; too large a change for this
tranche.

## Decisions

- **Precedence:** `SYSTEM_TEMPLATE` gains a `PRECEDENCE` block; the memory pack
  labels the playbook `PLAYBOOK vN (subordinate to CORE RULES):`.
- **Validation:** `validate_playbook_body` requires the five sections, caps the
  body at 400 words, and rejects known contradictions with core rules 3–5:
  the "skip names with no coin-specific news" / "flow absent, not neutral"
  veto, "funding is the thesis", and stop-optional language.
- **Risk:** `RiskContext { equity, mark, max_risk_pct }`; `risk_at_stop`
  returns `|mark − stop| × notional / mark` for the correct side.
  `physical_validate` rejects `MissingStop` and `RiskTooHigh`.
- **Sizing:** remove `size_multiplier`/`clamped_size` from the execution path.
  The model's `size_usd` is the final notional; the code enforces the risk cap
  and the venue floor. The prompt no longer states fixed 20%/10% sizes.
- **Funding:** `CHANNEL_KEYS` becomes `positioning = [oi_delta_sign]` and
  `flow = [news_sentiment]`; `funding_sign` is no longer a vote.
- **Leverage:** `MAX_LEVERAGE` moves to `validate.rs` and is enforced as
  `min(bracket_max, 20)`.
- **Shadow gate:** the auto-approve branch in `maybe_evolve` is removed; the
  boot auto-approve is a no-op for Queen proposals; `shadow_started` is
  journaled; activation requires a completed window and a promote.
- **History:** `queen_playbook.body_sha256` plus a `queen_playbook_audit`
  table; `save_playbook_version` refuses to change an existing version's body;
  `activate_playbook` validates, deactivates others, audits, and exports to
  `docs/playbook/vN.md`; a `playbook` binary exposes `list`, `validate`, and
  `activate`.
- **Request budget:** `pack_budget(request_tokens, base_chars, tool_tokens)`
  reserves the base prompt, tool schemas, and a message allowance; the pack is
  truncated to the remainder. A retry on a provider context-size error is a
  follow-up.

## What the builder still decides

- Exact SQL migration statements and the audit row shape.
- CLI argument parsing (`clap` is not a dependency; use `std::env::args`).
- Temp-dir handling in the export test.
- Whether to keep `longs_favourable_funding_sign` public for telemetry.
