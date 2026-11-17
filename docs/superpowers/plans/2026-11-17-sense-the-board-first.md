# Sense the Board Before the Queen Bets on It

**Goal:** Give the Queen the same code arithmetic the gate will apply, for every coin she might name, *before* she decides — so the "two channels agree" claim can never be made about a coin she has never seen code reads for, and BTCUSDT-style vetoes stop happening at 00:52 for the same reason they kept happening.

**Why:** 2026-11-17 decision 1977 (BTCUSDT short) is the reference incident. The EVIDENCE block the Queen was shown covered XRPUSDT / EVAAUSDT / DOGEUSDT. BTCUSDT had no row. The gate then computed `short_votes=[flow]` (price-structure abstained: `trend=0 setup=0`), applied `MIN_AGREEMENTS=2`, and vetoed with "fewer than two channels agree" while the Queen's rationale claimed two channels. The two readings cannot be reconciled because they are computed from disjoint evidence sets.

## What we know

- Pre-decision sensing (`fanout_specs`, `src/agent/loop.rs:2195`) covers only: the rotation coin when `AGENT_SCAN_ENABLED=false` (default — confirmed unset in `.env`), otherwise the `AGENT_SCAN_COINS` shortlist, plus held coins via `fanout_specs`' watchlist/held merge and the structure memo sweep. EVIDENCE therefore covers ~1–3 coins per cycle.
- Post-decision sensing (`decision_specs`, `src/agent/loop.rs:2265`) fills the gap for named coins — but after the Queen has already committed, so the Queen never sees the result.
- Over 141 deduplicated open/add intents in the indexed traces, 81 (57%) named a coin with **no EVIDENCE row** (BTCUSDT 20, SOLUSDT 8, XRPUSDT 7, …).
- The playbook forbids shorting `range_pos_1h < 0.25`; the Queen never received `range_pos_1h` for BTCUSDT (her `indicators` call was 15m; the 1h read lived only in the post-decision memo, whose vote was `0/0`).

## Design

Two changes, one behavioral invariant, no new veto class, no change to gate arithmetic.

### 1. Sense the tradeable board every cycle (the big item)

Replace the one-coin rotation with the full watchlist (capped), keeping the scan shortlist as an optional widener.

- New knob `AGENT_SENSE_WATCHLIST` (default `true`): when on, the pre-decision fan-out senses **every watchlist coin** (and held coins, deduped) instead of one rotation coin.
- New cap `AGENT_SENSE_COINS` (default `6`): bounds total sensed coins (watchlist ∪ holdings ∪ scan shortlist), so `AGENT_WATCHLIST_AUTO` top-10 deployments don't fan out 30 workers. If over the cap, keep watchlist order, then holdings, then the scan ranking; drop the rest.
- The rotation path stays as the fallback when `AGENT_SENSE_WATCHLIST=false` — nothing is removed, one env var restores it.
- `evidence_block` already prints one row per sensed coin; with the watchlist sensed, the Queen's board **is** the EVIDENCE block.
- `decision_specs` stays as-is: it still fills gaps for a coin named that was somehow not covered (belt-and-braces), and `MIN_AGREEMENTS`, `verdict`, `structure-1h` veto, and the range-reading requirement are untouched.

Expected effect on the incident: BTCUSDT (watchlist/held) is sensed at 00:51, EVIDENCE shows `short: votes=[flow] 1/2` (or BTCUSDT abstains entirely) — either way the Queen sees `TooWeak` and cannot write "two channels agree" without contradicting the row she was shown.

### 2. Prompt consequences (small, prompt-only)

- In the EVIDENCE RULE section (`src/agent/runtime.rs`), add: the EVIDENCE rows are the complete board; a coin with no row is not sensed, and the gate will refuse it. Do not open or add a coin without a row.
- Add `range_pos_1h` to `PROMPT_KEYS` (`src/agent/workers.rs`) so the one variable the playbook's short rule is written in actually reaches the Queen — it is already computed and already present in the price-structure memo; only the display filter drops it.

### 3. Cost and honesty notes

- This roughly triples pre-decision worker calls in this deployment (rotation 1 coin → watchlist 3: BTC/ETH/XRP). Worker calls are `gpt-oss:20b` on the same Ollama host; the post-decision fan-out for named coins stops duplicating them, because they are now already covered (`decision_specs` skips covered coins).
- The Queen will more often see `TooWeak` and return hold. That is the gate working earlier, not a bug; the alternative is what happened at 00:52.

## Explicitly out of scope

- Re-asking the Queen after the post-decision sensing ("confirm or withdraw"). Adds a second model call per off-board proposal; revisit only if (1) is not enough. Not needed if (1) lands, since the board covers what she can trade.
- Any change to quorum size, flow mention floor, or the gate's verdicts.
- The (already shipped) veto tally and coin-named memos.

## Tests

- Unit: `fanout_specs` senses the full watchlist when enabled (BTC, ETH, XRP → 9 coin memos + self-review) and still rotates with `AGENT_SENSE_WATCHLIST=false`; cap `AGENT_SENSE_COINS` is honoured.
- Prompt: `tests/prompt.rs` gains assertions for the EVIDENCE-coverage sentence and `range_pos_1h` presence via `PROMPT_KEYS` (memo line shows `range_pos_1h=0.185`).
- Existing `tests/loop.rs`, `tests/sizing.rs`, `tests/workers.rs` must stay green; the sensed-set change must not break `fanout_specs` neighbour tests (rotation fallback test must keep passing under `false`).

## Rollout

1. Land code with defaults as above; `.env` unchanged.
2. Observe the next live cycles: count `code_veto ... fewer than two channels` that name a coin that *was* in the EVIDENCE block — target: zero (all refusals become "Queen saw the numbers and the gate agreed").
3. Watch token spend in `data/` / dashboard for one day; if the fan-out cost hurts, flip `AGENT_SENSE_WATCHLIST=false` and revisit.

## Open questions for the owner

1. Is 6 the right `AGENT_SENSE_COINS` cap, or do you want the whole `AGENT_UNIVERSE_MAX=20` universe sensed (20×3 = 60 calls/cycle)?
2. Keep `AGENT_SCAN_ENABLED=false`? If enabled, the scan shortlist would be unioned in and sensed too.
3. Ship behind `AGENT_SENSE_WATCHLIST=true` default, or default `false` until you verify a cycle or two in paper?
