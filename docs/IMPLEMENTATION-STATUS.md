# Implementation status

Audit of the plan (`docs/superpowers/plans/2026-10-18-autonomous-agent.md`)
against the code. Updated after the gap-fix pass.

## Closed

| Gap | Now |
|---|---|
| No Binance market data | `binance/public.rs` (`MarketApi`), `parse.rs`, `brackets.rs`, `venue.rs`; wired in `main` |
| Triggers not wired | `agent/triggers.rs` (ATR/move/stop/funding); `run()` evaluates them every 10s |
| Workers not callable | `spawn_worker` tool + `BrainWorkerService` (pool, deadline, read-only, memo) |
| No memory retrieval | `Memory::context_pack` (playbook, theses, journal, calibration) fed into the brain each cycle |
| Perception not called | `cycle` calls `perceive` when `TYPESAFE_API_KEY` is set; journaled as `perception` |
| Tool stubs | `indicators` (SMA/EMA/RSI/ATR), `news` (RSS: Cointelegraph/Decrypt/CoinDesk, 45m TTL, keyword sentiment), `calibration` (summary + buckets) |
| Evolution only a gate | Real `shadow_run` paper replay; cadence emits `playbook_change`; `playbook_write` tool stores inactive candidates |
| Dashboard placeholders | Snapshot carries `closed_trades`, `calibration`, `shadow`; readiness strip reads them |
| Shallow replay | `tests/replay.rs` replays the full cycle and compares decisions + book |
| Executor no rounding/stops | `round_step` for tick/lot, bracket-aware leverage, `STOP_MARKET` and `TAKE_PROFIT_MARKET` |
| No evidence archive | `data/market-*` JSONL, decisions, equity, theses, calibration, fills, rejections, `metrics/daily-*.json`, `playbook/vN.md`, `workers/`, `runs/`, opt-in `traces/` |
| Kill-switch parity | `runtime::init` returns `None`, boot line asserted |

## Honest limits

- **News** uses the beebots RSS feeds (`NEWS_RSS_*`); with `NEWS_RSS_ENABLED=false` the tool returns an empty feed with a note.
- **`leverageBracket` is signed.** Paper uses the venue default (20x); live fetches it with the Queen's keys in the executor.
- **`AGENT_PROVIDER`** selects `laya` (default), `jev`/`typesafe`, `other`, or `none` for perception; `AGENT_DEEP_PROVIDER` selects the OpenAI-compatible brain.
- **Evolution**: the cadence marks a proposal due and the `playbook_write` tool stores a candidate; the promotion gate is code-owned and tested, but a full automatic propose→shadow→promote cycle still needs a model-authored body.
- **Paper starting equity** comes from `AUTOBEES_START_CASH` (default 10000); it is not reconciled from a venue balance.

## Test evidence

`cargo test` → 72/72 (+1 ignored live-RSS test, run with `--ignored`). `cargo clippy --all-targets -- -D warnings` clean.
`docker compose build` → engine, web, backup. Full stack verified on
`WEB_HTTP_PORT=18080` (dashboard 200, `/health` ok, `/snapshot`, SSE).
