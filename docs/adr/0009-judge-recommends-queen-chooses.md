# The judge recommends, the Queen chooses

Status: accepted. Decided 2026-11-18.

Context: two live trades were stopped on 2026-11-18, both at −1.12R. Neither lost on a missing veto; both
lost on the information the Queen received.

- XRPUSDT 07:22 UTC, short 0.99080, stop 0.99500, stopped in 31 minutes for −$4.74. The price-structure
  worker voted short because `setup = -1` (1h RSI 77.9), while the gate's own reading had 1h range 0.883 and
  15m volume 2.94× on a breakout — a short into expanding strength at the top of the range.
- SOLUSDT 09:53 UTC, long 75.07, stop 74.50, stopped in 41 minutes for −$4.24. The worker voted long because
  `setup = +1` on a range position of 0.399 taken over 200 bars. The same series over the gate's 50-bar
  window read 0.83, and the 15m reclaim had not confirmed (higher lows 1, volume 0.99×).

In both cases the recommendation and the tape disagreed, the Queen could see only the recommendation, and
the engine then had a second set of post-choice vetoes that could refuse her anyway — but none of them
refused these trades, because they read the same contradictory numbers. More gates in the same place would
have repeated the mistake.

Decision: the layer that recommends and the layer that chooses are different layers with different jobs.

- **Code** computes each reading once, on one window per fact, and builds one `RecommendationCard` per sensed
  coin. The 1h range is the gate's 50-bar window everywhere (`RANGE_POSITION_BARS`), so the card, the tools,
  the scan and the gate cannot print different numbers for the same series.
- **Laya** answers a `choice` over exactly `LONG`, `SHORT`, `HOLD`, described, per coin. Its answer becomes the
  card's side and conviction. An answer outside that vocabulary is no judgement.
- **The Queen** receives the cards plus the raw worker memos and chooses. She may accept a card, hold against
  it, or commission a worker to check it. A card places no order: a cycle whose cards say `LONG` and whose
  Queen holds produces zero orders, and a Queen who opens a coin her card says to hold gets her order.
- The `EVIDENCE` tally is gone as a separate block; the vote counts live inside the cards.
- Post-choice refusal is order integrity only: schema, venue symbol and minimum, position cap, no flip of a
  held position, free margin, leverage cap, a stop that protects nothing, a stop inside one round trip, the
  correlation cap, a close with no position, and the post-fill guard. None of these has an opinion about
  whether the trade is a good idea.
- The adaptive cost warning becomes a card warning (`cost_warn (ATR-scaled; base 0.35R × (1 + 0.5×ATR_5m_pct))`); only a stop the round trip cannot pay for is
  refused (`COST_RATIO_FLOOR = 1.0`).

Consequences:

- Laya is local, so one call per sensed coin is cheap and the whole sensed board (default 6) gets a
  recommendation. The paid LLM fan-out is still capped by `AGENT_SCAN_COINS` (default 3); the two caps answer
  different questions.
- The cycle fast path now fires only when **every** sensed coin is a confirmed `HOLD` (asked again in the
  reversed option order over a permuted state), no position is open, and this is not a scheduled review.
- The judge's label set changed, so `AGENT_PERCEPTION_GATE` and the archived states are on the old question.
  Re-tune with `eval_judgments` on states archived after this change before trusting the threshold; do not
  lower the gate to compensate (ADR 0008).
- `perception-*.jsonl` records now carry a `recommendations` array — one entry per sensed coin — instead of a
  single `label`. `export_perception` writes the three-option question and maps the code's screen onto
  `LONG`/`HOLD`.
- `AGENT_SHORT_FADE_VETO` no longer refuses anything. The measured fade reading (−0.27% at 24h) belongs on
  the card; `fade.rs` is kept for that reason.
- The active playbook body still says "Perception opportunity is the gate". CORE RULES take precedence and
  the prompt now carries the recommendation rule, but the next proposed playbook should drop that line.
- Position cap and correlation cap are still refusals: they are owner risk limits over the book, not
  judgements about a setup. They stay configurable and are not part of the opinion layer.
- What the card does not do is claim an edge. The measured record it carries is weak: `reclaim=1` nets
  +0.054% at 24h against −0.016% for `reclaim=0`, top-of-range longs +0.161%, every `setup` variant negative,
  and the live book 5W/13L at −0.29R per trade. The card improves the decision; it does not make the
  strategy profitable.
