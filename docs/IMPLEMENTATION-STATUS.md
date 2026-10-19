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
- **Daily USD cap** is enforced only when `AGENT_USD_PER_MTOK_IN` / `AGENT_USD_PER_MTOK_OUT` are set; `0` means price unknown and leaves that side unpriced (cap inert).
- **Funding booking and reconciliation** from beebots are not ported yet.
- **Position-management heuristics** from beebots are not ported; the Queen owns entry/exit.
- **`AGENT_SHADOW_TRADES`** is displayed and used by the gate, but a real shadow re-decision window is not loop-driven.

## Test evidence

`cargo test` → 76/76 (+1 ignored live-RSS test, run with `--ignored`). `cargo clippy --all-targets -- -D warnings` clean.
`docker compose build` → engine, web, backup. Full stack verified on
`WEB_HTTP_PORT=18080` (dashboard 200, `/health` ok, `/snapshot`, SSE).
