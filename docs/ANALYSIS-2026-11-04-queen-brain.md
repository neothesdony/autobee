# AutoBees — the Queen and her brain, 2026-11-04

**Scope:** the decision layer as it runs today: `src/agent/{runtime,brain,loop,tools,workers,channels,sizing,validate,guard,memory,evolution,perception,spend}.rs`.
**Evidence base:** code at `3d7c65c`, the live paper engine (container `autobees-engine-1`, uptime 12.6 h), `data/autobees.sqlite` (407 decisions, 12 closed trades, ≈2 430 workers, 1 152 journal rows), ≈7 450 archived model traces (~254 MB), and `cargo test` (green). Live counters drift because the engine keeps writing; all figures below are the 20:12 UTC snapshot unless stated.
**Status:** diagnosis. No code changed.

---

## 1. The shape of the thing

Two halves, deliberately unequal:

| Half | Owns | Lives in |
|---|---|---|
| **The Queen** | when to wake, what the book is, what the venue allows, what gets executed, what is remembered, when the playbook may change | `loop.rs`, `guard.rs`, `validate.rs`, `memory.rs`, `evolution.rs` |
| **The brain** | what to look at, what the data means, which side, which coin, what size, what stop | `brain.rs`, `tools.rs`, `workers.rs`, `channels.rs`, `sizing.rs` |

`DecisionMaker` (`loop.rs:36-56`) is the seam. The production implementation is `BrainMaker` (`runtime.rs:64-153`); `HoldMaker` (`runtime.rs:55-62`) is the disabled path. The brain never touches the book: orders are not a model tool (`tools.rs:717-728`). The executor reference in `ToolCtx` is carried but no tool reads it; positions and equity come from the ledger.

```
trigger ─► perception gate ─► fan-out workers ─► deep model + tools ─► JSON decision
                                                                         │
                     ┌───────────────────────────────────────────────────┘
                     ▼
        partition → schema → evidence quorum → sizing clamp → physical validate
                     ▼
        persist decision → execute under exec_lock → journal/archive/snapshot
                     ▼
        evolution (playbook proposal / shadow A/B)      guard task: stops, reconcile
```

## 2. One think cycle, in order

`QueenLoop::cycle_with` (`loop.rs:787-1626`) is the whole policy. The order matters:

1. **Kill switches.** Disabled → hold. Owner pause → hold, but the exit guard keeps running (`loop.rs:796-805`).
2. **Perception.** If a judge exists, `perceive()` asks a two-label Choice question — *opportunity* vs *no edge* — against `equity, free_margin, positions, marks` (`loop.rs:813-873`, `perception.rs:172-202`). It gates only when flat and not on a scheduled review. The gate reads **opportunity**, never confidence. A judge failure returns `None`, which means *no gate* — the cycle proceeds.
3. **Fan-out.** `fanout_specs` picks one rotating coin (watchlist + held) and runs four workers: price-structure, positioning, flow, self-review (`loop.rs:2501-2524`, `channels.rs:92-126`).
4. **Think.** `BrainMaker::decide_with` builds the system prompt (fixed constitution + memory pack + memo block + code's own evidence arithmetic) and runs the tool loop (`runtime.rs:99-114`, `brain.rs:332-435`).
5. **Engine-hold check.** Transport failure / daily cap are labelled and returned without recording a decision (`loop.rs:935-948`).
6. **Post-decision sensing.** Coins the Queen named that were not in the rotation are sensed now, because the sizing gate needs evidence for *those* coins (`loop.rs:958-988`, `decision_specs` at `loop.rs:2561-2578`).
7. **Shape.** Unknown actions are dropped, good ones survive; schema checks required fields and confidence range (`loop.rs:1006-1035`, `validate.rs:13-85`).
8. **Persist before acting.** The decision row is written before any order (`loop.rs:1037-1044`).
9. **Quorum + sizing.** For `open`/`add` only: require the coin to be sensed, require at least one channel to have spoken, require two agreeing channels, refuse a coin the evidence supports on both sides, halve size at exactly two agreements (`loop.rs:1135-1224`, `sizing.rs:102-272`).
10. **Physical validation.** Position cap, symbol exists, USDT pair, min notional, leverage bracket, margin after each earlier action, reduce-only/exit side, add-without-position (`validate.rs:155-294`).
11. **Execute.** One `exec_lock`, per-action rebuild of the venue view from the live ledger, exact base-quantity orders, client id `ab{decision}-{index}` (`loop.rs:1065-1589`, `to_order` at `loop.rs:2635-2690`).
12. **Book-keeping.** Fills → ledger; thesis upsert/close; calibration only on a full close; edge attribution; paper snapshot; archive; SSE events.
13. **Evolve.** `maybe_evolve` proposes a playbook at cadence or on degraded calibration, then either auto-approves it or shadow-runs it (`loop.rs:1685-1834`).

## 3. The brain

**Transport.** `HttpChat` (`brain.rs:62-238`) speaks OpenAI-compatible `/chat/completions`, with bearer auth, a hard timeout, optional `reasoning_effort` and `temperature`, and an optional JSON trace per call. No retry, no streaming, no backoff.

**Session.** `Session { model, system, messages }`. Every cycle is a fresh conversation: `run_with_system` clears the messages and injects `WAKE` (`runtime.rs:141-151`). Old tool chatter is intentionally discarded; continuity lives in the memory pack, not the context window.

**Loop.** Up to `AGENT_MAX_STEPS` completions (`brain.rs:338-435`):
- on the final step, tools are withheld and `FINAL_NUDGE` is appended;
- tool calls are executed sequentially; disallowed names return `READ_ONLY`; unknown names return the tool error and the model can recover;
- a text reply goes through `parse_decision`;
- an invalid reply gets exactly one no-tools `REPAIR_NUDGE` turn;
- exhaustion → `hold("step limit")`.

**Parsing.** This is unusually defensive and it works: fenced-JSON extraction, first balanced object, a field-wise rebuild of `{actions, rationale}` that survives misplaced brackets/quotes, plus three known malformed-array repairs (`brain.rs:471-621`). Over 2 200 Queen calls the database records **one** parse failure and **one** step-limit hold.

**Cost control.** `SpendTracker` charges prompt/completion tokens at configured rates, resets at UTC midnight, and refuses further turns at the cap (`spend.rs`, `brain.rs:376-381`). It is in-memory only.

**Model actually in use** (from `.env`): `ollama` / `beam`, reasoning `low`, temperature `0.1`, 60 s timeout, `AGENT_CONTEXT_TOKENS=8000`, 10 steps. The design's "DeepSeek-class thinker" is not what is running.

## 4. The authority boundary

What the Queen can do with tools (`runtime.rs:306-324`): read market, indicators, funding, OI, news, universe, positions, equity, history, calibration; write journal, lesson, playbook; spawn workers. Fourteen tools; four write (journal, lesson, playbook, spawn).

What she **cannot** do: place an order. `ToolName::Order` exists only so a hallucinated call receives a clear refusal rather than a retry invitation (`tools.rs:717-728`). This is the single most important safety property in the system: money moves only through `QueenIntent` → validation → executor.

What the code refuses on her behalf: non-USDT new risk, symbols the venue does not list, orders below venue minimum, leverage above the bracket, margin that is not there, exits on the wrong side, an `add` to a coin not held, a position-cap breach, an opposing-side open, an untradeable live book, and any `open` without two agreeing evidence channels.

That last one is the philosophical crack in the design: §8.6 promised *no code judgment*, but the two-channel quorum is a code-owned trading rule. Today the Queen is an L2.5 agent: the model picks the trade, the code decides whether it deserves to exist. That is not a bug — it is a deliberate post-mortem response to the October failure loop — but it means the experiment is no longer "does an autonomous agent trade well", it is "does a model plus a fixed evidence filter trade well".

## 5. Workers and the quorum

A worker is a short-lived brain with the same transport, a different system prompt, a restricted read-only tool set, a token budget expressed as 1-6 steps, and a hard deadline (`workers.rs:179-285`). Timeout and pool exhaustion become `missing` memos, never a blocked decision.

Each channel returns prose plus a `metrics` object with a small integer vocabulary. The code, not the model, turns those numbers into votes:

| Channel | Keys | Vote rule |
|---|---|---|
| price-structure | `trend`, `setup` | long if trend>0 **or** setup>0; short if trend<0 **or** setup<0 (can support both sides) |
| positioning | `funding_sign`, `oi_delta_sign` | sum, sign is the vote; `funding_sign` is inverted because negative funding favours longs |
| flow | `news_sentiment` | sign is the vote |
| self-review | `calibration_ok` | excluded from the quorum; labelled `[META: not a trade channel]` |

The quorum counts *agreement*, it does not net votes (`sizing.rs:198-232`). Two agreeing channels allow the trade at half size; three keep the Queen's size; one is `TooWeak`; evidence that supports both sides at ≥2 each is refused. The code's own arithmetic is rendered into the prompt as `EVIDENCE` (`channels.rs:184-208`) so the model cannot miscount it. The post-fix rationales do count channels ("3 short-leaning channels", "= 2 channels") and treat an opposing channel as opposition rather than a veto. The old phrase still surfaces — 226 journal lines contain "two-channel" — but the count is now the code's.

## 6. Governance around the brain

- **Exit guard** (`guard.rs`): a separate task, a separate cadence, no model. It closes only on a breached stop, full-position, reduce-only, exact base quantity, deterministic client id. It refuses to act on stale marks (`loop.rs:594-640`). Take profit is the Queen's job unless explicitly enabled.
- **Venue protection** (`executor.rs:597-706`): cancel all algo orders for the symbol, then place stop and take-profit. A failed stop escalates to a reduce-only close; a failed take-profit is warned and the stop stands.
- **Reconcile** (`loop.rs:356-531`): live only. Reads the account, cancels orphan orders, adopts venue positions and resting protection, refuses new risk until a reconcile succeeds, detects a book that moved mid-reconcile and retries. Funding is reported, not double-booked.
- **Isolation of execution**: the model turn is never under `exec_lock`; the guard and the order path are. That is why a stop can fire while the model is thinking.
- **Idempotency**: `ab{decision}-{index}` for Queen orders, `abg...` for guard closes, `abf...` for flatten. A lost response is looked up by client id instead of retried blind.

## 7. Memory and evolution

`Memory` is one SQLite connection behind a mutex: journal, theses, playbooks, workers, memos, tool stats, calibration, trades, decisions. Every journal write is redacted (`memory.rs:135-160`).

`context_pack` (`memory.rs:740-828`) orders by decision-relevance: playbook → open theses → calibration → recent memos → journal, with the journal capped at half the pack. That ordering is a direct response to the 2026-11-02 post-mortem and it fixed the worst prompt bloat (see §8).

Evolution (`evolution.rs`) is two triggers ORed: closed-trade cadence, or Brier degradation with enough samples. A proposal is stored inactive; with auto-approval off it enters a forward shadow window, each live decision is replayed against the candidate, the loop requires the candidate to have traded, and `promote()` requires it to beat the live book on per-trade expectancy and stay inside a 25 %-of-equity drawdown. With `AGENT_PLAYBOOK_AUTO_APPROVE=true` — the current setting — that gate is skipped entirely.

## 8. What the data says

As of 2026-11-04 20:12 UTC, paper, start equity 500:

| Metric | Value |
|---|---|
| Equity / PnL | 496.42 / **−3.58 (−0.72 %)** |
| Decisions | 407 (168 with empty actions, 41 %) |
| Closed trades | 12 (5 wins, 42 %) |
| Realised | **−4.08**; expectancy **−0.34/trade** |
| Avg win / avg loss | +0.77 / −1.14 (payoff 0.68) |
| Calibration | 11 samples, mean Brier 0.274; 5/11 hits at ~58 % stated (the self-review memo still saw 4/10) |
| Model calls | ≈2 220 Queen calls → 5.4 per decision |
| Workers | ≈2 430 (21 missing, the rest ok); 24.5 M tokens; $3.89 recorded |
| Tool calls | ≈14.5 k recorded; 58 unknown-tool attempts (0.37 % of 15 518 emitted) |
| Transport holds | 29 (7 % of decisions) |
| Perception holds | 56; gate pass rate 66 % |
| Spend today | $1.36 of a $10 cap, 3.79 M tokens |
| Prompt | 23 723 chars ≈ 5.9 k tokens (journal 16 k = half the budget) |

By edge class, **every declared edge is negative**:

| Edge | n | PnL | Expectancy |
|---|---|---|---|
| funding | 2 | −1.78 | −0.89 |
| trend | 5 | −0.98 | −0.20 |
| microstructure | 2 | −0.79 | −0.39 |
| mean-reversion | 3 | −0.53 | −0.18 |

This is 12 trades, so it is a small sample, not a verdict on the strategy. It is enough to say the system is not currently paying for the tokens it consumes.

Prompt size history is the clearest evidence that the memory fix mattered:

| Date | Queen calls | Avg prompt chars | Max |
|---|---|---|---|
| 2026-10-18 | 36 | 3 178 | 8 275 |
| 2026-10-21 | 494 | 48 596 | 105 126 |
| 2026-10-25 | 371 | 205 715 | 247 608 |
| 2026-11-01 | 77 | 160 583 | **258 496** |
| 2026-11-04 | 432 | 23 148 | 23 828 |

The 258 k prompt was 252 k of journal. The November 2 cap fixed it; the current prompt is inside the 8 k-token budget.

## 9. Findings

### P0 — the brain can rewrite protection with no validation

**The Queen changed an open position's stop using a stale price, and the code accepted it.**

The 19:46 HYPE cycle is three requests: `20261104-194629` (positions, equity, two ZEC indicators, ZEC candles), `20261104-194631` (a journal write), `20261104-194635` (the final JSON). There is **no HYPE market call anywhere in the cycle**. The only HYPE state in the prompt was the ledger position (`stop_px=86.5`, entry 84.665) and journal history. The model wrote:

> `HYPE short intact: price ~87.5 below stop 88.0, RSI neutral, structure not broken (declining lows). Approaching stop zone. Holding.`

and returned:

```json
{"action":"hold","coin":"HYPEUSDT","stop_px":"88.0","take_profit_px":"84.0"}
```

The mark was nowhere near 87.5. The 19:42 journal line has 84.123; a HYPE worker spawned by that decision fetched 1 h candles at 19:46:42 and reports `last close=83.70`; and the guard (which closes a short at mark ≥ 86.5) did not fire between 19:42 and 19:46. The stop moved from 86.5 to 88.0, widening per-unit risk from 1.835 to 3.335 (**+82 %**), and the take profit tightened from 83.0 to 84.0. The loop applied both to the ledger; in live the same path cancels and re-places the venue's resting protection, in paper it is a no-op. Nothing checked which side of the mark the stop was on, whether risk grew, or whether the price used to justify it existed.

The action is worse than a stale copy: `88.0 / 84.0` are exactly the first HYPE trade's protection levels, and `"87.487 below stop 88.0"` is the 15:06 journal line from that trade. Both are still in the 19:46 prompt (`[protect] stop=Some(88.0) take_profit=Some(84.0)`, `[thought] price 87.487 ...`). The model re-applied a dead trade's parameters. The 15:06 value was real then; it was repeated verbatim at 17:41 (`journal 1103`) and paraphrased at 19:46 (`journal 1148`). The journal is rendered without timestamps (`memory.rs:800-806`), so a four-hour-old price looks live.

Two independent gaps produce this:
- `positions()` returns the ledger `Position` and nothing else — no mark, no unrealised PnL, no distance to stop (`tools.rs:464`). The only way to know a held coin's current price is to call `market`/`indicators` for it, which this cycle did not do.
- a `hold` action is a protection write with no validation beyond "coin exists" (`validate.rs:71`, `loop.rs:1250-1289`). There is no stop-side check, no max-risk check, no "don't widen" rule.

The trade happened to end green (TP hit at 20:00). That is luck, not a defence: a stop placed absurdly far away silently removes the guard's reflex, and a wrong-side stop closes the position on the next tick.

### P1 — memo confidence is collected and then ignored

Every worker memo carries a confidence from the judge: *"Is this finding well-supported by the data the worker fetched, with concrete numbers?"* (`workers.rs:240-249`). The prompt renders it. The quorum does not use it.

Live distribution:

| Channel | n | Avg confidence | < 0.20 | < 0.05 |
|---|---|---|---|---|
| price-structure | 640 | 0.391 | 319 (50 %) | 253 (40 %) |
| positioning | 640 | 0.221 | 443 (69 %) | 376 (59 %) |
| flow | 640 | 0.518 | 252 (39 %) | 197 (31 %) |
| self-review | 412 | 0.157 | 333 (81 %) | 321 (78 %) |

The last prompt is the pattern in miniature: `price-structure (confidence 0.005)` still cast the only long vote. A channel the judge considers essentially unsupported counts exactly as much as `flow (confidence 0.930)`. Either the judge should be able to abstain/weight, or the confidence is a per-memo cost with no decision effect — and at ~2 400 memos it is not free.

### P1 — the current cycle's memos are in the prompt twice

`channels::collect` persists this cycle's memos before `decide_with` runs (`loop.rs:903-909` → `workers.rs:366-402`). `context_pack` then reads `recent_memos(4)` (`memory.rs:772-779`), which is exactly this cycle's four memos. `decide_with` appends the same four again as `MEMOS:` (`runtime.rs:99-113`).

Verified in trace `20261104-200040-428048.json`: both sections carry the same four names, the same findings and the same confidences, and `self-review` appears twice in a 23.7 k prompt. They are not byte-identical: `recent_memos` rebuilds each memo with an empty `numbers` map (`memory.rs:605-614`), so the first copy lacks the `[trend=1, setup=0]` suffix that the live `MEMOS:` copy has. The prose is duplicated; only one copy carries the numbers. The 2026-11-02 analysis diagnosed this exact anchor mechanism; the ordering fix landed, the duplication did not.

The duplicated voice is also the *least reliable* one: self-review averages 0.157 confidence and is both the first memo in the block before the journal and the last line before the evidence block. It is the prompt's bookend.

### P1 — the context budget is not a total budget

Only the memory pack is capped at `AGENT_CONTEXT_TOKENS × 4` chars. The `MEMOS:` and `EVIDENCE:` blocks are appended after it and are not counted against that cap (`runtime.rs:104-111`); memo prose is never truncated. Today the two blocks are ~1.5 k chars, so this is a latent rather than an active problem, but nothing bounds a verbose memo. The pre-fix 258 k prompt — 252 k of it journal — is the reminder of what an uncapped block can do; the journal itself is now capped.

Separately, `decision_specs` will run three workers for every coin a decision names, with no count limit (`loop.rs:2561-2578`, `channels.rs:103-126`). That is a cost hole, not a prompt-size hole: those memos arrive after the decision and are used only by the sizing gate.

### P1 — protection churn

`Ledger::set_protection` returns `true` whenever the symbol has a position, whether or not anything changed (`ledger.rs:119-135`). The loop treats `true` as "protection updated": it journals, saves the paper ledger, and calls `sync_venue_protection` (`loop.rs:1250-1289`). The journal holds **208 `protect` rows** for 12 trades, and most of them changed nothing — the largest single group is 61 identical XRP rows (`stop=Some(1.26) take_profit=Some(1.3)`), then 52 identical HOT rows, then 17 identical HYPE rows.

In paper this is noise and extra SQLite writes. In live, `sync_protection` **cancels all algo orders and re-places them** (`executor.rs:606-704`). Every unchanged protection update is therefore a real cancel/replace cycle and a brief window with no resting stop — once per review/trigger, for the life of every position.

### P1 — reliability and cost accounting

- **29 transport holds** (7 % of decisions): 25 × 45 s timeouts, 1 × 60 s, 2 × 401, 1 connect error. `HttpChat` has no retry/backoff; a transient 5xx or timeout costs the whole cycle. The 401s were an auth problem, but timeouts are weather.
- **`SpendTracker` is in-memory** (`spend.rs`). The cap resets on restart, and there is no persisted per-day or per-decision cost. A crash loop can spend the cap repeatedly, and the database cannot answer "what did this decision cost".
- **Traces are always on** (`AGENT_TRACE=true`): ≈7 450 files, ~254 MB. Useful, but retention and disk budget should be explicit.

### P2 — smaller, real

- **`open` does not require a stop or a thesis.** `check_decision` requires coin, side, positive size and a confidence in range (`validate.rs:50-85`); `thesis`, `invalidation` and `stop_px` are optional. All 29 opens in the database happen to carry a stop (28 also a take profit), so this is an unenforced rule rather than an observed miss. The design's "no thesis, no trade" and "write the level before entry" are not code rules.
- **The lesson loop does not exist.** `lesson_write` has zero uses and there is no `lesson` journal kind; nothing writes a review or lesson on close. `invalidation` is stored and printed, never checked. Edge attribution is archived for the dashboard but never retires a losing edge — all four classes are negative and none has been retired.
- **Shadow replay is not paper/live parity.** A trim converts at `pos.entry`, not the mark (`evolution.rs:143-148`), while live converts at the mark (`loop.rs:2652-2666`); the replay ignores position cap, min notional and leverage brackets; `calibration_delta`, `selectivity_delta` and `edge_thesis_edit` are hard-coded (`evolution.rs:329-339`). The `paper-live-parity` plan already lists some of this.
- **Auto-approval bypasses the gate.** With `AGENT_PLAYBOOK_AUTO_APPROVE=true`, the Queen's proposals activate immediately (`loop.rs:1716-1748`); the deterministic `promote()` never runs. Separately, boot activation picks the newest inactive version above the active one (`runtime.rs:230-255`) — including a candidate a shadow window had rejected, if the flag is toggled on later.
- **`workers_per_decision=0` silently disables all new risk**, not just sensing: every coin is then `sensed=false`, and the evidence gate vetoes every open (`loop.rs:1147-1170`). A cost-saving setting is a trading kill switch.
- **`history` is not history.** It returns the newest journal rows of any kind (`tools.rs:466-473`), so 40 % perception rows crowd out decisions. `journal_read` is the same function; the Queen has only `history`.
- **Tool hallucination is rare and handled.** 58 of 15 518 emitted calls (0.37 %) name a non-existent tool — mostly `final` (35), plus `close`, `price_history`, `open_position`, `order`. Each gets an error object and the loop continues; none reached execution.

## 10. What is genuinely strong

- **The separation is real.** The model cannot move money directly, cannot call `order`, and no tool reads the executor reference. Every trade is a serialisable intent that passes two validators before an order exists.
- **Validation is opinion-free where it should be.** Venue filters, margin, brackets, reduce-only sides, exact quantities, lot rounding — all deterministic, all tested.
- **The guard is independent.** It runs on its own task, on its own cadence, refuses stale marks, closes full positions with exact quantities, and reconciles the local book to the venue instead of trusting its cache.
- **Failure defaults to inaction.** Transport error, parse failure, step exhaustion, missing evidence, unreconciled live book — every one ends in a hold, never a guess. An unreadable action is dropped; the cycle holds only when nothing survives.
- **Memory is bounded and ordered by relevance**, redacted on write, and the ordering reflects a real post-mortem.
- **The code shows the model its own arithmetic.** `EVIDENCE` gives the model the count it would otherwise have to derive from prose. The post-fix rationales use it, though the old "two-channel" phrase persists in 226 journal lines.
- **Test suite is green** (`cargo test`, all suites), including replay, guard, gate, parity and live-switch tests.

## 11. Recommendations, in order

1. **Give `positions()` the mark.** Add `mark`, `unrealised`, `distance_to_stop_pct` from `ctx.marks` (already in `ToolCtx`). It would have put the true 83.70 in front of the model instead of the 87.5 it copied from the journal.
2. **Validate protection writes.** Require a stop on the correct side of the current mark; reject a stop that increases per-unit risk unless the action is `close`/`trim` or an explicit `widen` flag is set and journaled; journal old→new. A stop the model cannot justify against a fresh mark should not reach the venue.
3. **Timestamp the journal in the prompt.** `- [kind] 2026-11-04T19:42Z coin: text`. Undated claims are indistinguishable from live ones; this is the mechanism behind the four-hour echo.
4. **Make memo confidence do something.** Either abstain a channel below a threshold (e.g. 0.20) or weight the agreement count; otherwise delete the judge call and keep the cost.
5. **Deduplicate the prompt.** Pass the current memo ids (or a `since_id`) to `context_pack` and exclude them from `RECENT WORKER MEMOS`; keep one voice per memo.
6. **Cap the whole prompt and the fan-out.** A character cap on `MEMOS`/`EVIDENCE`, and a coin cap on `decision_specs` (e.g. two named coins per cycle) with the cost journaled.
7. **Return "changed" from `set_protection`** and skip journal/snapshot/venue sync when nothing moved.
8. **Retry transport errors once with backoff** for timeout/429/5xx, and **persist spend** to `meta` so the daily cap survives a restart.
9. **Enforce the rules the playbook claims**: stop required on open, non-empty thesis and invalidation, lesson written on close, invalidation checked at review, losing edge classes retired after N trades.
10. **Decide the evolution policy**: either auto-approve (and delete the shadow code path) or the shadow gate (and turn the flag off). Fix trim-at-entry and the hard-coded promo metrics before trusting it either way.

## 12. Open questions for the owner

- Is the two-channel quorum the strategy, or a guardrail around the model's strategy? Today it is both, and the Queen's playbook is written as if it were the strategy.
- Is `beam` + `reasoning=low` the intended thinker, or a cost experiment? The design named a DeepSeek-class model; the traces show a small model inventing tool names 0.37 % of the time and a price it did not fetch.
- Should the Queen be allowed to widen a stop at all? The playbook says never; the code says yes.
- Is 12 trades in 16 days the intended tempo for a system that spends 2 430 worker calls to get there?

## 13. Verification pass

The P0 chain and the live counters were re-checked against the raw traces and SQLite before this document was finalised. Corrections made:

- **Unknown-tool count.** The first pass counted 36 141 tool calls by scanning every message in every request, which double-counts calls replayed as history in later steps of the same conversation. The correct count is **58 unknown of 15 518 emitted** (0.37 %).
- **"One open without a stop"** was a misread of a `(has_stop, has_tp)` grouping. All 29 opens carry a stop; the single outlier has no *take profit*. The rule is still unenforced in code, but the data does not show a miss.
- **Memo duplication** is real but not byte-identical: the `RECENT WORKER MEMOS` copy is rebuilt from SQLite with an empty `numbers` map, so it lacks the `[trend=1, setup=0]` suffix. Same names, findings and confidences; four memos, twice.
- **Calibration** is 5/11 hits at ~58 % stated, not 4/10. The 4/10 figure is the self-review memo's own snapshot from before the 20:00 close.
- **Trace size** is ~254 MB, not ~390 MB; the earlier number was the directory inode size, not the files.
- **The 19:46 mark.** The equity archive has no timestamps, so it cannot pin a row to a minute. The P0 now rests on three timestamped facts instead: the 19:42 journal price (84.123), the HYPE worker that fetched 1 h candles at 19:46:42 (`last close=83.70`), and the guard not firing at any point between.
- **Paper does not touch the venue.** `sync_venue_protection` returns immediately when the executor has no venue; the stop change was written to the ledger. The cancel/replace hazard is a live-path risk, not something that happened in paper.
- **The stale values are traceable.** The 19:46 prompt contains the first trade's `[protect] stop=Some(88.0) take_profit=Some(84.0)` and `[thought] price 87.487 ...` lines, and the decision re-applies exactly 88.0/84.0. The model copied a dead trade's parameters; it did not invent a new level.

No other finding changed.

## Appendix — where to look

| Concern | File:lines |
|---|---|
| Maker seam, loop config | `src/agent/loop.rs:36-118` |
| Cycle | `src/agent/loop.rs:787-1626` |
| Quorum clamp | `src/agent/loop.rs:1135-1224` |
| Execution | `src/agent/loop.rs:1065-1589` |
| Evolution | `src/agent/loop.rs:1685-1834` |
| Runner / triggers | `src/agent/loop.rs:2177-2399` |
| BrainMaker + constitution | `src/agent/runtime.rs:64-198` |
| Tool loop + JSON repair | `src/agent/brain.rs:267-621` |
| Tool surface | `src/agent/tools.rs:16-205, 366-730` |
| Channel definitions | `src/agent/channels.rs:11-208` |
| Quorum arithmetic | `src/agent/sizing.rs:15-272` |
| Validation | `src/agent/validate.rs:13-294` |
| Guard | `src/agent/guard.rs:16-134` |
| Memory pack | `src/agent/memory.rs:740-828` |
| Workers | `src/agent/workers.rs:179-402` |
| Perception | `src/agent/perception.rs:26-202` |
| Spend | `src/agent/spend.rs` |
| Protection sync | `src/exchange/binance/executor.rs:597-706` |
