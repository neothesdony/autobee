# Token budget of the Queen's turn — 2026-11-25

What the deep model is actually billed for, measured across 4,299 traced requests of
`deepseek-v4.1-flash:1017` (2026-11-21 → 11-25), and the two payload changes that came out
of it.

## Bottom line

1. **The tool results were 59% of every request; the system prompt 41%.** Mean request
   44.5 KB (~12,000 tokens). Nothing else comes close: mean model output was 126 tokens.
2. **Two tools were almost all of it.** `news` 3,087 calls at 19.0 KB each (58.7 MB) and
   `market` 2,819 calls at 16.8 KB each (47.2 MB). `indicators` was 2.0 KB, `universe`
   1.1 KB, `calibration` 1.0 KB; `positions`, `equity`, `funding`, `open_interest`,
   `journal_write` were all under 40 bytes.
3. **`news` returned every headline in the window.** The macro branch serialised the whole
   feed: 250 titles, 37 KB in the largest sample, re-sent on every later step of the turn.
4. **`market` returned fields nothing reads, at full Decimal precision.** Every bar carried
   `quote_volume` and `taker_buy_quote_volume` (flow is computed from the raw candles before
   the payload is built) and every computed reading carried its raw scale —
   `"ema20":"58847.553729750434267355016897"`.
5. **After the change: tool results 113 → ~46 MB, all request text 191 → ~124 MB (35%
   smaller)**, measured by replaying the same corpus through the new serialisation. No
   reading changed: `stats`, the mention histogram, the judge's scoring text and the card
   all still come from the full data before serialisation.

## What changed

| file | change | why it is safe |
|---|---|---|
| `src/agent/tools.rs` `market_payload` | bar rebuilt field by field: `open_time, open, high, low, close, volume, complete`; decimals through `brief` | no tool, card or gate reads either quote-volume field; `stats` is computed from the raw `Candle`s above it |
| `src/agent/tools.rs` `indicator_payload` | every reading printed through `brief` (8 significant figures, `normalize`) | 8 sf holds a price to its tick and a percentage to 1e-8; the card's own numbers are unchanged |
| `src/agent/tools.rs` `news` (macro branch) | `items` capped at `MACRO_HEADLINES = 8`, plus `item_count` | the count is the reading; the judge still scores the first 40 titles; `mentions` still counts the whole window |

Tests updated where they asserted the old printing: `the_macro_call_keeps_every_headline`
became `the_macro_call_caps_the_headline_list` plus a 20-headline fixture
(`a_long_macro_feed_is_capped_but_counted`); the two in-crate tests that compared payload
strings to `Decimal::to_string()` now compare numerically at 1e-6.

## Measured before / after (corpus replay)

| payload | before | after | saving |
|---|---|---|---|
| `market` results | 47.2 MB | 31.4 MB | 33% |
| `news` results | 58.7 MB | 7.4 MB | 87% |
| all tool results | 113.1 MB | 46.0 MB | 59% |
| all request text | 191.5 MB | 124.4 MB | 35% |

At the configured $0.15/Mtok input that is roughly $7.8 → $5.0 over the five-day window,
and — more usefully — 35% less prompt processing per step, which is where the cycle's
wall-clock time goes.

## What is left

1. **The system prompt is now the largest single block** (18.1 KB ≈ 4.9k tokens, re-sent on
   every step). A 20% trim is ≈ 8% of the remaining spend, but it is the contract — it needs
   its own review, not a size pass.
2. **Compaction thresholds now bite earlier.** `COMPACT_PREVIEW_CHARS = 400` was sized when
   a news result was 19 KB; at 1.5 KB a 400-char preview is a much larger share of the
   evidence. Raising it to ~800 keeps the total below the old cost and loses less.
3. **`reviewed[]` should come from the code**, not the model (see the nexus-finance note):
   it is the last place a model can write numbers the engine already has.
