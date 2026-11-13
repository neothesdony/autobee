# AutoBees — the Queen's token budget, 2026-11-11

**Scope:** why one Queen decision costs what it costs on the OpenAI-compatible transport
(`src/agent/{brain,runtime,tools,workers,channels,memory,spend}.rs`), and what to change.
**Evidence base:** code at `0cc9cef`, the live engine's log through 2026-11-11 14:18 UTC
(1,554 completed calls, 14.75 M input + 0.98 M output tokens), `data/autobees.sqlite`
(107 live cycles, $2.77, 685 Queen calls, 872 worker calls), and the day's 1,557 trace
files in `data/traces/`.
**Status:** diagnosis. No code changed.

---

## 1. The number

| Metric | Value |
|---|---|
| Tokens today (to 14:18 UTC) | **15.73 M** (14.75 M in / 0.98 M out) |
| Cost at `0.15 / 0.60` per Mtok | **$2.77** (input $2.21, output $0.59) |
| Live cycles | 107 |
| Tokens per cycle (mean) | **145,706** |
| Heavy cycles (>140 k) | 62 cycles, average **198,959** |
| Wall time per cycle | 42 s mean, **57 s** for the >140 k class, 97 s max |
| Queen requests | 685 (≈6.4 per cycle) |
| Worker requests | 872 (≈8.1 per cycle) |
| Request input tokens | mean 9,493, median 8,703, p90 25,391, p99 34,779, **max 41,502** |
| Output tokens | mean 628/call; reasoning is ~1,177 chars (~370 tokens) per call |

The daily cap is `$10`; today's run-rate is ~$5/day, so **the cap is not the binding
constraint**. The binding constraints are latency (57 s on the heavy half), the 60 s
transport timeout, and the gap between `AGENT_REQUEST_TOKENS=8000` and the 41 k-token
requests actually sent.

## 2. Where the tokens go

Input is 94 % of tokens and 79 % of cost. Within input, for the 685 Queen requests:

| Component | Chars / cycle | Tokens/day | Share of all tokens |
|---|---|---|---|
| **Queen system prompt** (memory pack + base) | 173 k | **5.9 M** | **37 %** |
| **Queen tool-result history, replayed** | 161 k | **5.5 M** | **35 %** |
| Queen assistant turns, tool-call envelopes, wake | 38 k | 1.3 M | 8 % |
| Worker input | 66 k | 2.3 M | 15 % |
| Output (content + reasoning) | — | 1.0 M | 6 % |

Two facts make the top two rows behave the way they do:

- **The memory pack is rebuilt per cycle but re-sent on every step.** The pack is
  22.7 k chars/request (85 % of the 26.5 k system prompt) and the cycle averages 6.4
  requests, so the pack alone is ~145 k chars per cycle.
- **Tool results are replayed 4.14× on average.** 2,076 distinct tool results produced
  8,818 tool messages across the day (17.2 M chars vs 4.15 M unique). Every new step
  re-sends every earlier result. A six-step cycle pays for its first tool batch six
  times.

### 2.1 The memory pack, line by line

Per Queen request (26.5 k chars total, ~8.4 k tokens at the day's 3.15 chars/token):

| Section | Chars/req | Share |
|---|---|---|
| `RECENT JOURNAL` | 10,160 | 38 % |
| `CONTEXT AS OF` + playbook + theses + attribution | 5,700 | 22 % |
| `BASE` (constitution, schema, rules) | 3,714 | 14 % |
| `MEMOS` (this cycle) | 3,468 | 13 % |
| `RECENT WORKER MEMOS` (previous cycle) | 3,289 | 12 % |
| `CALIBRATION` | 106 | 0.4 % |

The journal is the largest single block. It renders ~9 entries because each entry's
full text is printed (`memory.rs:1412-1426`); `thought` entries average 1,187 chars and
`hold` entries 915 chars. Half the journal budget is reserved for it. The previous-cycle
memo block is 3.3 k chars of **unattributed** prose: `recent_memos` rebuilds each memo
with `numbers: {}` and `coin: ""` (`memory.rs:1021-1047`), so the Queen cannot tell
which coin those four findings are about.

### 2.2 The tool payloads

Unique calls per Queen cycle: **19.4**. Unique result chars per cycle: 38.8 k; replayed
160.7 k. The fat ones:

| Tool | Unique calls | Total chars | Avg chars |
|---|---|---|---|
| `news` | 160 | 1.90 M | **11,871** |
| `market` | 609 | 1.68 M | 2,765 |
| `indicators` | 764 | 0.41 M | 537 |
| `universe` | 93 | 0.15 M | 1,581 |
| everything else | 450 | 0.01 M | tiny |

`news` with no `coin` returns **all 330 cached headlines** (`tools.rs:635-659`), ~12 k
chars. It is replayed 4.1× on average. `market` returns 50 raw `Candle` objects with
eight fields each (`tools.rs:479-497`).

### 2.3 The long tail

Input tokens by step across all 1,554 calls:

| Step | Calls | Mean input | Sum |
|---|---|---|---|
| 0 | 512 | 2,068 | 1.06 M |
| 1 | 510 | 5,742 | 2.93 M |
| 2 | 126 | 11,346 | 1.43 M |
| 3 | 93 | 17,200 | 1.60 M |
| 4 | 89 | 20,856 | 1.86 M |
| 5 | 79 | 23,505 | 1.86 M |
| 6 | 61 | 25,790 | 1.57 M |
| 7 | 43 | 28,286 | 1.22 M |
| 8 | 24 | 29,532 | 0.71 M |
| 9 | 17 | 30,815 | 0.52 M |

Steps 0–1 are mostly the 411 workers (one or two calls each). Steps 3–9 are almost
entirely Queen. **Steps 5–9 are 5.9 M tokens, 37 % of the day, in 303 calls (20 %).**
`AGENT_MAX_STEPS=10` is the single most expensive default.

### 2.4 Workers

411 workers, ~2.2 M true input tokens (15 %). The database says 6.1 M because
`workers.rs:271-318` measures each worker as `spend.tokens() - tokens_before` on the
**shared** tracker: four parallel workers each absorb their siblings' charges. The
recorded averages (price-structure 18,866, flow 17,743, self-review 16,181) are roughly
3× the trace-derived cost (~5–6 k). This does not change the cycle total, but it makes
per-worker optimization decisions wrong.

### 2.5 Output and reasoning

978 k output tokens, $0.59/day. 1,170 of 1,555 responses carry a `reasoning` field;
average 1,177 chars (~370 tokens). The largest call spent **5,232** output tokens on
5,661 input tokens. `reasoning_effort=low` is sent (`brain.rs:156-158`), but the provider
may be ignoring it. Reasoning is not recorded in the trace (only `content` and
`tool_calls` are) and no `max_completion_tokens` is sent, so this cost is both invisible
and unbounded.

The split matters: reasoning is concentrated on **tool-selection** steps, not the trade
decision. Across today's 680 bracketed Queen calls, tool-call responses averaged 1,982
reasoning chars; the 92 final answers averaged 709. Cycles with more calls also carry
more reasoning per call (correlation +0.40), which is consistent with harder cycles
rather than proof that reasoning is shortening the loop.

A controlled test on the exact step-0 body (same system, same wake, same 14 tool
schemas, same temperature; four calls, ~$0.006):

| `reasoning_effort` | Completion tokens | Reasoning | Tool calls |
|---|---:|---|---|
| `low` #1 | 170 | 0 chars | equity, positions, market, market |
| `low` #2 | 279 | 399 chars | market, market, equity, positions |
| `none` #1 | 52 | none | equity, positions, universe |
| `none` #2 | 52 | none | equity, positions, universe |

So Ollama Cloud **does honour `none`** and it cuts step-0 completion by 3–5×. It also
changes tool selection: the `none` runs fetched `universe` instead of a price, which may
cost an extra step later. That is the trade-off.

Break-even: a tool-step reasoning block is ~600 tokens (~$0.00036); one extra step is
~15 k input tokens (~$0.0026). **Reasoning pays for itself if it prevents one extra step
in ~7 calls.** Given that the model already averages 19 tool results per cycle, that is
plausible but not provable from today's data. Hence: measure, do not assume.

## 3. What `AGENT_REQUEST_TOKENS=8000` actually does

It sizes the memory pack, and nothing else (`runtime.rs:196-207, 342-345`). With the
current values:

```text
base prompt            3,714 chars  ->   928 tok  (at the code's 4 chars/token)
tool schemas           3,811 chars  ->   952 tok
message reserve                            256 tok
-----------------------------------------------------
pack budget = 8000 - 928 - 952 - 256 = 5,864 tok
pack cap    = 5,864 x 4             = 23,456 chars
```

`AGENT_CONTEXT_TOKENS=8000` does not bind; the request-derived 5,864 does. The pack
actually assembled is ~19.3 k chars (playbook ~2.4 k, context/theses/attribution ~2.7 k,
previous memos ~3.3 k, journal ~10.2 k), so it is under the cap but still ~6.1 k tokens at
the observed 3.15 chars/token. Base + current memos + evidence add another ~8.2 k chars,
so **step 0 is ~8.4 k tokens, not 8 k**, and steps 1..N are unbounded.

Two further problems with treating the number as a token budget:

- `max_chars = budget_tokens * 4` assumes 4 chars/token. JSON decimals and tool output
  run at ~3.15, so a *full* pack costs ~27 % more tokens than the budget says.
- Lowering it is not a safe substitute for trimming. `context_pack` truncates the tail
  when the assembled text exceeds `max_chars` (`memory.rs:1393-1396`), and the journal is
  last. The non-journal block is ~9.1 k chars, so:

| `AGENT_REQUEST_TOKENS` | Pack budget | Pack cap | Effect |
|---:|---:|---:|---|
| 8000 (current) | 5,864 tok | 23.5 k chars | pack ~19.3 k; journal ~9 entries |
| 6000 | 3,864 tok | 15.5 k chars | journal falls to ~6 entries |
| 5000 | 2,864 tok | 11.5 k chars | journal falls to ~2 entries |
| 4000 | 1,864 tok | 7.5 k chars | cap is below the 9.1 k non-journal block: truncates mid-playbook/previous memos, journal gone |

So 8000 is not an optimization and not a cap — it is the current pack-sizing value, and
it is already exceeded by the first request. Keep it until the section trims land; the
real guard has to live in `ChatToolBrain::run`.

This matters beyond today's cost: any future prompt addition compounds across 6–10
steps, and a provider with a 32 k context would fail on requests the client believed
were 8 k.

## 4. What to change, in order

### P0 — make the budget a real budget (`brain.rs:498-689`)

Before each `transport.complete`, estimate the wire size (system + messages + tool
schemas) and, if it exceeds `request_tokens`, compact the oldest tool exchanges. Keep
the last two assistant/tool batches verbatim; replace older tool results in place with a
compact digest (the scalars `collect_numbers` already extracts plus the last close/RSI
or top headlines). Never drop an `assistant` message that carries `tool_calls` without
dropping its paired `tool` messages. After each response, calibrate the estimator from
`usage.prompt_tokens` (the day's ratio is ~3.15 chars/token, not the 4.0 used by
`pack_budget`).

This is the structural fix: it caps every cycle regardless of what the model does, and
it turns the 4.14× replay factor into ~2×. Expected **−2 to −3 M tokens/day**.

### P1 — cap the payloads at the source (`tools.rs`)

- `news`: add a `limit` (default 10) and stop returning all 330 headlines for macro.
  For a coin, cap `candidate_headlines` too. The macro `items` is 12 k chars per call.
- `market`: return a compact bar (`t, o, h, l, c, v`) or the last 30–40 bars plus a
  summary (last, 20-bar high/low, change %, volume mean). Candle Decimal strings are
  long; 50 bars is 2.8 k chars.
- Add a global guard in the tool loop: any result over ~6 k chars becomes
  `{"ok":true,"truncated":true,"chars":N,"preview":"…"}`. Truncate at a value boundary,
  never mid-JSON inside a field the model will parse.
- Batch the repeated reads: 7.1 `indicators` + 5.7 `market` calls per Queen cycle for
  2–3 coins are largely duplicates. A per-cycle `(symbol, tf, n)` cache that returns
  `{"cached":true,"see":"step 2"}` when the same call is already in history saves both
  tokens and exchange rate limit (the Binance public client has no candle cache).

Expected **−2.5 to −3 M tokens/day**.

### P1 — shrink the memory pack (`memory.rs:1301-1442`, `workers.rs:99`)

- **Journal:** cap each rendered entry to ~320 chars, drop `perception` rows (1,548 of
  ~3,080 rows; one per cycle) and unchanged `protect` rows, and lower the journal share
  from 1/2 to 1/3 of the pack. Fetch entries by character budget, not `budget/40`.
  Expected 10.2 k → ~4 k chars/request.
- **Memos:** `MAX_FINDINGS_PROMPT_CHARS` 1,200 → 400. Render the previous cycle's memos
  as metrics-only, or only for held coins; the current copy has no coin and no numbers.
  Expected 6.8 k → ~2 k chars/request.
- Keep the playbook (2.4 k chars) and the base rules (3.7 k).

Expected **−1.8 M tokens/day**.

### P1 — cap the step tail (`AGENT_MAX_STEPS`)

Set `AGENT_MAX_STEPS=5` (6 if replay shows decision loss). The final-step nudge already
withholds tools and forces JSON (`brain.rs:504, 524-536`). Validate on archived cycles:
count actions changed, confidence changed, and new "step limit" holds. Steps 5–9 are
5.9 M tokens; a 5-step cap removes most of them, and also removes the history they
re-send. This is the largest single lever and the one with the most behavioural risk.

### P2 — stop paying models for arithmetic (`channels.rs`, `runtime.rs:569-577`)

The code already owns the vote rules. Three of the four channels are conversions:

| Channel | Current work | Deterministic replacement |
|---|---|---|
| positioning | funding sign + OI delta sign | sign of two numbers |
| self-review | Brier / samples / hit rate | `pooled_calibration()` + buckets |
| price-structure | trend from `velocity_z`/`ema20_slope_pct`; setup from `rsi14`/`range_position` | the thresholds already written into the question |
| flow | news relevance + direction | keep the LLM (or judge) worker |

Replacing three workers with a Rust function removes ~1.5–2 M true tokens/day, three
~1 k-char memo lines, and the latency of a pool round. Keep `flow`, and cap its news.
If workers are retained, set `AGENT_WORKER_TOKENS=1536` (3 steps; `steps =
budget/512`, currently 6).

### P2 — trim the tool surface (`runtime.rs:526-544`)

14 tools are serialized on every non-final step. `lesson_write` had one call today,
`journal_read` is an alias of `history` and had zero, `playbook_write` had zero (the
cadence path uses the proposer, not the tool). Expose them conditionally (review cycles)
or remove them. `order` should stay if you want the explicit refusal. Expected
**−0.2 to −0.4 M tokens/day**.

### P3 — OpenAI-compatible transport (`brain.rs:140-343`)

These do not all reduce tokens, but they make the spend visible and the prompt
cacheable:

1. **Parse cache usage.** `usage.prompt_tokens_details.cached_tokens` (OpenAI),
   `prompt_cache_hit_tokens` / `prompt_cache_miss_tokens` (DeepSeek), and
   `completion_tokens_details.reasoning_tokens`. Today `Usage` keeps only
   `prompt_tokens`/`completion_tokens` (`brain.rs:315-324`), so cached input is charged
   at the full `$0.15/Mtok` and the cap cannot see whether caching works. Add
   `AGENT_USD_PER_MTOK_CACHED` if the provider discounts it.
2. **Send `max_completion_tokens`** (e.g., 1,500) and handle `finish_reason == "length"`
   as a parse failure. Output is only 6 % of tokens but currently unbounded; one call
   spent 5,232 tokens on reasoning.
3. **Order the prompt for prefix cache.** Put the static base first (already), then the
   playbook (rarely changes), and move `CONTEXT AS OF` to the end. Within a cycle the
   prefix is stable, so steps 2..N should hit a provider cache if one exists. Verify
   `cached_tokens` before relying on it; Ollama Cloud may not cache.
4. **`parallel_tool_calls: true`** explicitly. The traces show batching already happens,
   but a provider that defaults it off costs one extra round trip (and one extra system
   resend) per tool.
5. **`response_format: {"type":"json_object"}`** on the final and repair turns. Test per
   provider; the existing repair path already covers models that ignore it.

**Reasoning policy.** Do not flip `REASONING_EFFORT=none` as the first cost cut. Output is
6 % of tokens / 21 % of cost, and reasoning is roughly half of output, so the ceiling is
~10–13 % of spend; the input-side fixes above are 4–8× larger. The controlled test shows
`none` is honoured and saves 3–5× completion tokens at step 0, but it changes tool choice,
and one extra step (~15 k input) erases ~7 reasoning blocks. Run a one-day A/B (or a
replay A/B) comparing `low` vs `none` on: calls/cycle, tool calls/cycle, step-limit holds,
action rate, and expectancy. Keep `none` only if the loop does not get longer. If you want
to keep reasoning where it matters, add per-call effort (workers `none`, Queen `low`) or
split the loop into a research phase (`none`) and a decision phase (`low`) rather than
disabling it globally. In all cases, cap the outlier with `max_completion_tokens` and
record `reasoning_tokens`.

### P3 — make the accounting honest

- Fix the per-worker delta (`workers.rs:271-318`) by summing `usage` inside the worker's
  run (or by giving each task a scoped counter). The current per-worker rows are ~3×
  too high.
- Record `usage` (input, output, cached, reasoning) in each trace JSON. The 533 MB of
  traces cannot answer "what did this step cost"; `queen_cycles` only has totals.
- Add one `queen_calls` row per request (cycle id, step, input, output, cached,
  reasoning, tool, duration) — the queryable basis for every future optimization.
- Charge Laya/TypeSafe judge calls to the same cap if they are metered. Today only the
  deep model is charged; `HttpJudge` never touches `SpendTracker` (`perception.rs`).

### P4 — cadence

107 cycles/day is the multiplier on everything. `AGENT_REVIEW_MIN=30` plus triggers;
the cheapest fifth of cycles today (19 of 107 at ~15 k tokens and ~5 s) are the ones the
perception gate stops before the brain runs. Coalesce triggers inside a window, or add a
deterministic pre-screen (candle close + ATR move) before waking the deep model. This is
a strategy change, not a prompt change; treat it separately.

## 5. Minimum viable experiment (no code)

Before touching code, run one day at:

```text
AGENT_MAX_STEPS=5
AGENT_CONTEXT_TOKENS=4000
AGENT_WORKER_TOKENS=1536
```

That is roughly −40 % expected, and it tells you how much of the tail is the model
needing the steps versus the prompt inviting them. Keep `AGENT_WORKERS_PER_DECISION>0`:
zero does not save money, it marks every coin unsensed and vetoes every open
(`loop.rs:1147-1170`).

Then land P0 and P1 in that order. A realistic stack is **15.7 M → 6–8 M tokens/day
(−50 to −60 %), $2.8 → $1.1–1.5/day**, with the heavy-cycle p50 falling from ~199 k to
~100–120 k and cycle time from 57 s to ~30 s.

## 6. What not to cut

- **The perception gate.** It is cheap and produces the cheapest fifth of cycles (19 of
  107 at ~15 k tokens); cutting it would make every cycle a brain cycle.
- **The latest tool batch.** The final decision needs the evidence it just fetched.
- **The base rules.** 3.7 k chars (~1.2 k tokens); they are the contract.
- **The `order` tool's refusal.** Removing it does not save meaningful tokens and turns
  a clear refusal into an unknown-tool retry invitation.

## 7. Verification

- `cargo test --test replay --test prompt --test memory --test workers`.
- Replay the 2026-11-11 archive with old vs new prompt on the same `ToolCtx`; compare
  actions, coins, sides, sizes, confidence, and hold reasons. The replay harness already
  drives `DecisionMaker` (`tests/replay.rs`).
- Track daily: tokens/cycle, calls/cycle, p50/p95 request tokens, step-limit holds,
  transport holds, action rate, expectancy, and `queen_cycles.cost`.
- If a change lowers tokens but changes the action distribution, it is a strategy change
  and belongs in the evolution/shadow gate, not a silent prompt edit.

## Appendix — where to look

| Concern | File:lines |
|---|---|
| OpenAI-compatible transport, usage parse | `src/agent/brain.rs:140-343` |
| Tool loop, final nudge, tool replay | `src/agent/brain.rs:498-689` |
| Tool schemas and payloads | `src/agent/tools.rs:116-239, 479-706` |
| Memory pack and journal render | `src/agent/memory.rs:1301-1442` |
| Previous-cycle memos | `src/agent/memory.rs:1021-1047` |
| Memo prompt cap | `src/agent/workers.rs:97-108` |
| Worker step budget and delta | `src/agent/workers.rs:271-318` |
| Pack sizing | `src/agent/runtime.rs:196-207, 342-345` |
| System assembly | `src/agent/runtime.rs:118-141` |
| Channel prompts | `src/agent/channels.rs:29-98` |
| Spend accounting | `src/agent/spend.rs:75-99` |
| Config knobs | `src/config.rs:415-421` |
