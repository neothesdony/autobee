# nexus-finance as the Queen — 2026-11-25

Three rounds of testing `nexus-finance` on `http://192.168.200.107:1234/v1` against the
engine's deep-model path (`AGENT_DEEP_*` in `.env`): round 1 through the endpoint as
loaded, round 2 with no template of mine — raw completions and the format the model
card documents, round 3 after the owner replaced the shipped template in LM Studio with
Qwen2.5's canonical one. Round 1–2 diagnosed the packaging; round 3, with the plumbing
fixed, isolates the weights.

**Round 3 result: the template override fixes delivery and nothing else.** Both quants
then accept the prompt (`prompt_tokens` 30 → 425 / 6,860), still return `tool_calls: []`
at every budget tried, and the engine still fails — `transport failure: request timeout
after 120000ms` at 128.4 s, `tool_calls=[]`, `actions=0`. Details in "Round 3" below;
the verdict at the top of this document stands unchanged.

## Bottom line

1. **The GGUF ships a broken chat template, and that is why the endpoint is unusable.**
   `tokenizer.chat_template` in `nexus-finance-q8_0.gguf` is an Ollama-Modelfile string,
   not Jinja:

   ```
   <im_start>
   {system_message}
   <im_end>
   <im_start>user
   {prompt}
   <im_end>
   <im_start>assistant
   ```

   LM Studio cannot interpolate it, so it passes the text through verbatim: every
   `/v1/chat/completions` request reaches the model as a **30-token prompt**, whatever
   was sent (10-word question, 8.8k-token prompt, and a request carrying a tool schema
   all report `prompt_tokens: 30`). The model answers by continuing a Claude-Code
   transcript — `ASSISTANT (tool call) Bash input={"command": "cd /tmp/glint && make
   pyaot …` — with `tool_calls: []` and `finish_reason: length`.

2. **The model card documents a different, correct format.** The card (and the
   `fableforge-ai/NEXUS-Finance` base, `Qwen/Qwen2.5-1.5B-Instruct`) says ChatML with
   **pipes**: `<|im_start|>system … <|im_end|> <|im_start|>user … <|im_end|>
   <|im_start|>assistant`. The vocab confirms it — `<|im_start|>`/`<|im_end|>` are
   tokens 151644/151645, and `<tool_call>`/`</tool_call>` are 151657/151658. The
   pipeless `<im_start>` in the shipped template tokenizes as ordinary text. The GGUF
   packaging is defective; the weights are a Qwen2.5-1.5B-Instruct fine-tune.

3. **Run with the documented format, the weights still do not produce a decision.**
   Hand-building the card's ChatML around the engine's real 19.3 KB system prompt
   (`prompt_tokens: 6860`), the model emits its own `<|begin assistant|>` markers and
   then **copies the schema's placeholder example**: `"action":"open|add|hold"` — the
   pipe-joined alternatives, not an action — with invented numbers (`size_usd 10000`,
   `stop_px 94`, "price is 2.3x the 1m EMA"), then repeats the same block three times
   until `max_tokens`. Nothing in it was read from a tool; the engine's parser would
   reject the action name.

4. **No function calling in any dialect, though `<tool_call>` tokens exist.** Asked, in
   the documented Qwen tool format, to call `market` for BTCUSDT 1h, it never emits
   `<tool_call>{"name":…}</tool_call>`. It emits a bare `{"coin":"BTCUSDT","tf":"1h"}`
   in a fenced block, or plain `{"name": "equity", "arguments": {}}` lines, plus a
   hallucinated endpoint (`/api/v2/market`). LM Studio's Qwen tool parser needs the
   `<tool_call>` wrapper, so the engine receives zero `tool_calls` — and the Queen's
   entire evidence path is 13 read-only tools.

5. **The card's 25/25 tool-use score does not transfer.** It is a self-reported
   30-prompt, 0–5-scored evaluation with no published prompts, harness or responses,
   run through Ollama (which reads the same broken template). It says nothing about
   OpenAI-style `tool_calls` over `/v1/chat/completions`, which is what the engine
   speaks.

6. **Two live engine runs, both fail the same way.** 15:31 local: decision #3350
   `parse failure` (two traces, `content: ""`, `tool_calls: []`). 15:46 local: journal
   `hold — transport failure: request timeout after 120000ms`. Retest at 16:00 local:
   the provider test again **FAILED in 300.0 s** with
   `transport failure: request timeout after 300000ms`. Measured throughput is ~80
   tok/s, so one unbounded step (32k context) is ~410 s — beyond any timeout the engine
   sets, and `HttpChat` sends no `stop`, `AGENT_MAX_OUTPUT_TOKENS=0` sends no
   `max_tokens`.

7. **The host offers nothing else right now.** `deepseek-v4-pro-qwen3.5-9b-…` fails to
   load (`llama-server … exited before becoming healthy`); `qwen3.8-27b-…` fails
   (`insufficient system resources`). `nexus-finance` is the only loaded LLM on
   `.107:1234`.

8. **Do not leave `.env` on this model.** The last working brain in the traces is
   `deepseek-v4.1-flash:1017` — decisions #3346–#3349 at 15:20–15:25 local, with
   tool-backed rationales.

## Evidence

Round 1 — the endpoint as loaded:

| test | request | result |
|---|---|---|
| live provider test | `cargo test --test deep_provider_live -- --ignored --nocapture` | **FAILED in 300.0 s** — `transport failure: request timeout after 300000ms`, `tool_calls=[]`, `actions=0` |
| model identity | `GET /api/v0/models` | `qwen2`, 1.5B, `Q8_0`, ctx 32768 loaded, `King3Djbl/nexus-finance-GGUF` |
| chat, 10-word prompt | `max_tokens: 40` | `prompt_tokens: 30`, transcript continuation, `finish: length` |
| chat, 8.8k-token prompt | system+user ≈ 4,400 tokens each | `prompt_tokens: 30` — **prompt discarded** |
| chat with tool schema | 1 function, `tool_choice: auto` | `prompt_tokens: 30`, 64 tokens in 1.30 s, `tool_calls: []` |
| template text as raw prompt | `/v1/completions` with the literal template | `prompt_tokens: 31`, same continuation → template rendered verbatim |
| GGUF metadata | range-read of `tokenizer.chat_template` | the Ollama-style string above — **shipped in the file** |

Round 2 — no template of mine:

| test | request | result |
|---|---|---|
| engine retest | same provider test, 16:00 local | **FAILED in 300.0 s**, same timeout |
| raw instruction prompt | `/v1/completions`, no markers, `max_tokens: 300` | invented action: `{"action":"buy","symbol":"BTCUSDT","size":0.5,"price":91300}` — not the schema, prices fabricated, block repeated |
| documented ChatML, real prompt | `<|im_start|>` per card, 6,860 prompt tokens | `<|begin assistant|>`, then the schema example verbatim with `"action":"open|add|hold"` and invented numbers, repeated ×3 |
| documented ChatML, tool call | `<tools>` block, Qwen `<tool_call>` instruction | no `<tool_call>`; a fenced `{"coin":"BTCUSDT","tf":"1h"}` plus invented endpoint `/api/v2/market` |
| pipeless `<im_start>` + role `output` | 6,871 prompt tokens | valid JSON `{"actions": [], …}` — but copied the example's gate readings (`1m cross age 12 > 4`) |
| throughput | 271 tokens at `max_tokens: 512` | 3.43 s ≈ **80 tok/s** → 32k context ≈ 410 s |

Engine record, `data/traces` (55,290 traces, 2 with `nexus-finance`) and `queen_journal`:

```
2026-11-25 15:31:55  hold  live  parse failure            (decision #3350)
2026-11-25 15:46:25  hold  live  transport failure: request timeout after 120000ms
```

Both traces show `messages: 2` (system + wake), `response.content: ""`,
`response.tool_calls: []`.

## Round 3 — after the template override

The owner replaced the GGUF's pipeless template in LM Studio with Qwen2.5-Instruct's
canonical Jinja (pipes, `tools` branch, `<tool_response>` for `role: "tool"`) and
reloaded. Two model ids are served: `nexus-finance@q8_0` and `nexus-finance@q4_k_m`.

| test | `@q8_0` | `@q4_k_m` |
|---|---|---|
| plumbing: 400-word message | `prompt_tokens 425` ✓ | `prompt_tokens 425` ✓ |
| plumbing: real Queen prompt | `prompt_tokens 6860` ✓ | `prompt_tokens 6860` ✓ |
| tool probe, `tools` + `tool_choice: auto`, temp 0, 600 tok | `tool_calls: []`, 600 tok of unclosed ` thinking` | `tool_calls: []`, same |
| tool probe, 1200 tok, temp 0.2 | `tool_calls: []` | — |
| trivial probe ("reply exactly PONG") | `thinking` cut off | `'\n> The> deleteUserAccount 104\n'` — degenerate |
| real Queen prompt, 1200 tok | 1200 tok, `finish: length`, **no JSON**, invents a whole board: `BTCUSDT: HOLD (1h) \| 1h rsi 22.5 range 0.02/50 slope -0.2 … mean-reversion n=5 w=2 avgR -0.08 net -0.87` | 1097 tok, `finish: stop`, `<\|begin inner\|>` markers, `1h EMA20: 54.97`, `funding +0.7x`, "open for years" |
| engine `deep_provider_live` | **FAILED** — 128.4 s, `transport failure: request timeout after 120000ms`, `tool_calls=[]`, `actions=0` | killed mid-run at >60 s (300 s timeout) |

The `@q8_0` board is the worst artifact in this document: RSI, range position, ATR,
lower-low counts and per-edge attribution (`avgR -0.08 net -0.87`) reproduced in the
engine's own card syntax, none of it read from a tool. The journal would store it as
evidence.

Why the engine still times out even with the prompt arriving: `HttpChat::complete`
sends no `stop` and `AGENT_MAX_OUTPUT_TOKENS=0` omits `max_tokens`, so a reply that
never closes its ` thinking` block runs to the 32k cap. At the measured ~80 tok/s that is
~410 s, against a 120 s (journal) / 300 s (`.env`) client timeout. Bounding the turn
(`AGENT_MAX_OUTPUT_TOKENS=1024`) would convert the timeout into a fast parse failure —
it does not produce a decision.


## Round 4 — `qwen_qwen3-4b-instruct-2507`, with live data

Same endpoint, model swapped for `Qwen/Qwen3-4B-Instruct-2507` (Q4_K_S, ctx 31232). This one
clears every wire requirement the other two failed:

| test | result |
|---|---|
| plumbing (400-word message) | `prompt_tokens 425`, answered exactly `PONG` |
| tool round trip, 2 tools | **2 valid `tool_calls`**, args `{}` and `{"coin":"BTCUSDT","tf":"1h","n":30}` |
| `deep_provider_live` (engine, 2-step budget) | **passed 4/4**, 6.9–8.2 s, tools `universe,positions,equity,history,news`, valid decision |
| real 19 KB Queen prompt + real 13-tool set | 8 valid calls in one turn: `equity, positions, market 1m ×2, indicators 5m ×2, news ×2` |
| full cycle, live Binance + live RSS, 6-step budget (2 samples) | ~55 s each, 8 tool calls, valid JSON, hold |

Then the defects, which are about evidence rather than protocol:

1. **Timeframes are conflated in the gate field.** Sample 3 returned
   `{"coin":"BTCUSDT","gate":"1m cross age 41 > 4"}`; recomputed from live klines at that
   minute, BTCUSDT's 1m EMA10/30 cross age was **13**, and its **15m** cross age was **41** —
   the model had called `indicators {"coin":"BTCUSDT","tf":"15m"}` and `market {"…","tf":"1m"}`
   and carried the 15m number into the field it labelled 1m. Samples 1–2 reported `12`,
   which was inside the plausible range for the real 1m value at the time (~9–13 by this
   independent EMA recomputation, ±2 bars depending on bar accounting); an earlier draft of
   this note said those were copied from the prompt's schema example, and sample 3 disproves
   that — the value moves with the data, it is simply taken from the wrong timeframe.
2. **It invents a gate the playbook denies.** "volume ratio of 0.716, below the required
   threshold of 1.5". The playbook states no volume multiple is required and nothing
   refuses a trade on a low one.
3. **Readings are misread.** `sentiment 0.14` described as negative and as "weak flow";
   a 41-bar-old EMA cross called "a potential trend reversal"; a bearish structure read as
   "declining trend with intact lower highs" in the same sentence.
4. **The `reviewed` list is short.** The playbook requires one entry per coin in the
   RECOMMENDATION block (ten coins); live samples emitted one entry (`BTCUSDT`) while
   holding across the book.

The direction of these errors is over-conservative — every sample held, so the failure mode
is a silent never-trades Queen, not a bad trade. Execution safety is unaffected (the code's
own validation and the Guard own the exits); the damage is to the journal, calibration and
the evolution loop, which would learn from invented gate readings.

## What a fix would take

1. **Override the template in LM Studio** (the file's own template will never work
   there). Qwen2.5's canonical Jinja:
   ```jinja
   {% for m in messages %}<|im_start|>{{ m.role }}
   {{ m.content }}<|im_end|>
   {% endfor %}<|im_start|>assistant
   ```
   with `<|im_end|>` as a stop string. This makes the prompt arrive; it does not make
   the model call tools.
2. **Bound the turn in the engine:** `AGENT_MAX_OUTPUT_TOKENS=1024`. `HttpChat::complete`
   sends no `stop`; with `0` it also omits `max_tokens`, so an EOS-less reply runs to
   the context cap and trips the timeout.
3. **Accept what is left:** a 1.5B model that copies schema placeholders and invents
   readings, with no `tool_calls` on the wire. Steps 1–2 would make it *answer*; the
   journal would then fill with fabricated gate numbers, which is worse than a hold.

## Recommendation

Revert `AGENT_DEEP_MODEL` / `AGENT_DEEP_API_BASE` to the deepseek route that was
producing decisions at 15:25 local, and treat `.107:1234` as unavailable for the Queen
until a model with native tool calling and a working ChatML template is loaded there.
`nexus-finance` is a 1.5B finance-tuned completion model in a mis-packaged GGUF: a chat
toy, not a decision engine.
