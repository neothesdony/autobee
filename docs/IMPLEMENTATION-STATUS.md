# Implementation status

Audit of the plan (`docs/superpowers/plans/2026-10-18-autonomous-agent.md`)
against the code. Updated after the gap-fix pass.

## Closed

| Gap | Now |
|---|---|
| No Binance market data | `binance/public.rs` (`MarketApi`), `parse.rs`, `brackets.rs`, `venue.rs`; wired in `main` |
| Triggers not wired | `run()` evaluates review, candle close (`AGENT_WATCHLIST` + `AGENT_TRIGGER_CANDLE`), ATR move, stop proximity, funding flip, and news every 10s |
| Workers not callable | `spawn_worker` tool + `BrainWorkerService` (pool, deadline, read-only, memo) |
| No memory retrieval | `Memory::context_pack` (playbook, theses, journal, calibration) fed into the brain each cycle |
| Perception not called | `cycle` calls `perceive` when `TYPESAFE_API_KEY` is set; journaled as `perception` |
| Tool stubs | `indicators` (SMA/EMA/RSI/ATR), `news` (RSS: Cointelegraph/Decrypt/CoinDesk, 45m TTL, keyword sentiment), `calibration` (summary + buckets) |
| Evolution only a gate | Real `shadow_run` paper replay; cadence emits `playbook_change`; `playbook_write` stores inactive candidates. Automatic shadow→promote is still not loop-driven. |
| Dashboard placeholders | Snapshot carries `closed_trades`, `calibration`, `shadow`; readiness strip reads them |
| Shallow replay | `tests/replay.rs` replays the full cycle and compares decisions + book |
| Executor no rounding/stops | `round_step` for tick/lot, bracket-aware leverage, `STOP_MARKET`/`TAKE_PROFIT_MARKET`, `SIM_FEE_BPS` paper fees |
| No evidence archive | `data/market-*` JSONL, decisions, equity, theses, calibration, fills, rejections, `metrics/daily-*.json`, `playbook/vN.md`, `workers/`, `runs/`, opt-in `traces/` |
| Kill-switch parity | `runtime::init` returns `None`, boot line asserted |

## Honest limits

- **News** uses the beebots RSS feeds (`NEWS_RSS_*`); with `NEWS_RSS_ENABLED=false` the tool returns an empty feed with a note.
- **`leverageBracket` is signed.** Paper uses the venue default (20x); live fetches it with the Queen's keys in the executor.
- **`AGENT_PROVIDER`** selects `laya` (default), `jev`/`typesafe`, `other`, or `none` for perception; `AGENT_DEEP_PROVIDER` selects the OpenAI-compatible brain.
- **Deep tool loop** sends the system prompt, a wake user turn, and the OpenAI tool schemas on every request; provider errors include the response body. The deep timeout defaults to 45s because a cycle makes several reasoning calls.
- **Orders are not a model tool.** The Queen returns validated `actions`; giving the model a direct `order` tool would bypass `check_decision` + `physical_validate`.
- **Paper account survives restarts.** Every successful fill snapshots the ledger to SQLite (`meta` key `ledger:paper`); boot restores cash, margin, positions, and stops when `AUTOBEES_START_CASH` matches. Live mode is not locally restored until venue reconciliation exists.
- **Evolution**: the cadence marks a proposal due and the `playbook_write` tool stores a candidate; the promotion gate is code-owned and tested, but a full automatic propose→shadow→promote cycle still needs a model-authored body.
- **Paper starting equity** comes from `AUTOBEES_START_CASH` (default 10000); it is not reconciled from a venue balance.
- **Daily USD cap** needs `AGENT_USD_PER_MTOK_IN` / `AGENT_USD_PER_MTOK_OUT` to be priced. With either at `0` the cap cannot trip, and the engine says so at boot and on the dashboard (`spend_unpriced`).
- **Funding booking and reconciliation** from beebots are not ported yet.
- **Position-management heuristics** from beebots are not ported; the Queen owns entry/exit.
- **`AGENT_SHADOW_TRADES`** is displayed and used by the gate, but a real shadow re-decision window is not loop-driven.

## Fixed on 2026-10-20

The gap audit in `docs/ANALYSIS-2026-10-20.md` found four correctness bugs, all
now fixed with regression tests.

| Bug | Root cause | Fix |
|---|---|---|
| The Queen could never short | `size_multiplier` sized on the *signed* score, so a unanimous bearish quorum (−3) sized at zero and every short was vetoed | `size_multiplier` uses the score's magnitude; the two sides size identically |
| A close added to the position | The model's own side ("long" to close a long) went into the order, so the fill landed on the same side as the book | `physical_validate` forces the exit side from the venue's position side; `VenueView::position_side` is required, not defaulted |
| A stop closed one position three times | A notional-sized close left a dust remainder that kept the breached stop | Reductions carry the exact base quantity (`OrderReq::reduce_qty`); the guard re-reads the live ledger and refuses to close a position twice |
| The daily spend cap was inert | `AGENT_USD_PER_MTOK_IN/OUT=0` meant "price unknown", so the cap never tripped while 200k tokens were burned | The rates are set in `.env`; an unpriced cap now warns at boot and shows on the dashboard |

Also fixed: the promote gate could only ever promote a candidate that never
traded (drawdown 0 × 1.25 tolerance); the evolution path was unreachable
(`AGENT_EVOLVE_MIN_TRADES`); the perception gate could suppress a scheduled
review; the shadow replay diverged from the live path (now the same exit-side
and fee rules); a position flip carried the old entry price and protective
levels into the new side; the journal was not redacted; `RUST_LOG=debug`
produced 21MB/day of hyper frames.

## Test evidence

`cargo test` → 206/206 (+1 ignored live-RSS test, run with `--ignored`).
`cargo clippy --all-targets -- -D warnings` clean.
`cd dashboard && pnpm build` → `tsc --noEmit` + vite clean.
`docker compose build` → engine, web, backup. Full stack verified on
`WEB_HTTP_PORT=18080` (dashboard 200, `/health` ok, `/snapshot`, SSE).
