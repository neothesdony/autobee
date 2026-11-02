# AutoBees — the Queen's evidence loop, 2026-11-02

**Scope:** why the Queen still reports "No two-channel agreement" while the code's
quorum finds one. Code at `bc5180d`; live decision trace
`data/traces/20261102-154526-474542.json`; worker memos 1621–1624; playbook v2 active.

**Status:** diagnosis only. The implementation plan is
`docs/superpowers/plans/2026-11-02-evidence-visibility.md`.

---

## 1. The current cycle

At 2026-11-02 15:45 UTC the rotation coin was ETHUSDT. The three channel memos were:

| Channel | Reading | Code vote |
|---|---|---|
| price-structure | `trend=1`, `setup=0` — higher lows, above EMA20 | long |
| flow | `news_sentiment=1.0` — ETH-specific headlines bullish | long |
| positioning | `funding_sign=1`, `oi_delta_sign=0` — positive funding | short |

Replayed through the real `sizing::evidence_report` and `sizing::verdict`
(`cargo run --example verify_eth`, removed after the check):

```text
long=["flow", "price-structure"]
short=["positioning"]
balanced=false
verdict_long=Allow
verdict_short=TooWeak
```

The Queen returned `actions: []` and wrote *"No two-channel agreement."* The code
would have allowed a half-size ETH long. The gate was never consulted because the
Queen proposed nothing.

## 2. What the Queen actually saw

The decision trace's system prompt is 21,697 characters. It contains:

- `PLAYBOOK v2`, including *"When no two-channel agreement exists, cash is the position."*
- `CALIBRATION: 7 samples, mean brier 0.292`.
- The ETH **flow memo twice**: once in `RECENT WORKER MEMOS`, once in the final
  `MEMOS:` block. It says *"aggregated reading sentiment for ETHUSDT is 1.0 (bullish)."*
- The **self-review memo twice**: first in `RECENT WORKER MEMOS`, last in the final
  `MEMOS:` block. It says *"Recent journal shows consistent holds with no two-channel
  agreement."*
- **22 occurrences of "two-channel"** in the prompt.
- The final line before the model's answer is the self-review memo.

The model's response begins with the same phrase. It is repeating the anchor it read
twice, not reporting a fresh count.

The confidences are not rendered:

| Memo | Confidence |
|---|---|
| flow (bullish ETH) | **0.9722** |
| self-review ("no agreement") | **0.0034** |

`memo_block` and `context_pack` print only `name: findings`. The low-confidence echo
and the high-confidence bullish evidence have equal authority in the prompt.

## 3. Why the flow vote is ignored

1. **The veto heuristic.** The Queen treats the one opposing positioning channel as a
   veto: *"funding +0.000034 positive … positioning conflicts with a long."* That is
   the old pre-rewrite rule — one opposing channel cancels the agreeing channels. The
   code was changed to stop doing that.
2. **A misapplied risk rule.** She writes *"No funding-only entries per playbook."*
   This is not funding-only: price structure and flow both agree. The rule says funding
   cannot be the *only* thesis; it does not say funding must agree.
3. **Playbook ambiguity.** The active v2 says *"Open only with price structure plus one
   of positioning/flow/news pointing the same way"* and *"Crowded positioning is fuel
   after structure confirms, never the thesis."* Price structure + flow satisfy the
   first sentence; the Queen reads "fuel" as *positioning must agree*.

## 4. Why the prompt produces the veto

- **Primacy and recency.** The self-review memo is first in `RECENT WORKER MEMOS` and
  last in `MEMOS:`. The phrase brackets the whole prompt.
- **Unscored meta-channel.** The self-review is account-level, not one of the three
  trade channels. `evidence_report` ignores it because its `coin` is empty, but the
  prompt presents it alongside trade evidence. It is an unscored fourth voice.
- **No computed votes.** The code's `long_votes`/`short_votes`/`verdict` are never
  shown to the Queen. She must count channels from prose.
- **No confidence.** The self-review's 0.0034 and the flow's 0.9722 are discarded at
  the prompt layer.
- **The gate is post-decision.** `evidence_report` only runs inside the
  `Open`/`Add` branch. A hold never exercises it, so the Queen never receives a
  correction.

## 5. The claim is wider than the scan

The trace's tool calls were:

- `universe` → a symbol list.
- `positions`, `equity`.
- `indicators` for BTC and ETH only.
- `funding` for BTC and ETH only.

Only ETH was channel-sensed by the rotation. BTC was a manual two-tool check. The other
18 names were not scanned. "No two-channel agreement anywhere in the universe" is a
global claim from a two-name manual check plus one sensed coin.

## 6. Why the context fix did not change the outcome

The reorder put calibration and recent memos before the journal, and capped the journal
at half the pack. That was necessary but insufficient:

- It changed what the Queen sees, not the veto heuristic.
- It moved the recent-memos section, whose first line is the self-review, **ahead**
  of the journal, while the self-review still sits at the **end** of `MEMOS:`.
- It did not show the code's computed votes.
- It did not restore confidence.

The journal cap reduced the visible echo from 28 to 19 "two-channel" lines in the
journal section, but the self-review still states the conclusion directly.

## 7. The path dependence

The active v2 was proposed from a context of **728 journal lines, 184 of which
mentioned "two-channel,"** plus four memos and calibration. It hardened exactly that
conclusion. Auto-approval then activated it without the shadow A/B test that would have
required the candidate to trade and beat the live book.

Since then, every hold writes another "no two-channel agreement" line, and the
self-review worker summarizes those holds back into the prompt:

```text
journal of holds → self-review repeats the conclusion
      → Queen repeats it in the next rationale
      → journal records it again → next prompt
```

## 8. What this rules out

- **Not the quorum arithmetic.** It allows the ETH long.
- **Not missing evidence.** The flow memo is present twice.
- **Not the market.** The code sees a two-channel agreement.
- **Not the context volume.** The prompt is already 21.7k characters; more journal
  would worsen the echo.
- **Not the auto-approval flag alone.** It activated v2, but the current hold is a
  prompt-interpretation failure on a code-allowed cycle.

## 9. Scope of the fix

This plan changes the **evidence presentation**, not the strategy:

1. Render the code's per-coin votes and verdict in the prompt.
2. Show memo confidence and the channel numbers.
3. Label the self-review as meta and stop it from restating the journal's conclusion.
4. State the no-veto rule explicitly.
5. State that perception opportunity is the gate; confidence is recorded, not a veto.

The playbook/code policy fork is a separate decision. It should be made after the
Queen can see the code's count.

## 10. The 15:59 self-review memo

The exact memo (worker 1628, confidence **0.1993**, 2026-11-02 15:59:24) says:

> Recent journal shows repeated holds due to no two-channel agreement; perception
> opportunities 0.69-0.94 with confidences 0.11-0.67. Calibration: 7 samples, mean
> Brier 0.292; buckets include 0.72->0 and 0.6->0 outcomes, indicating overconfidence,
> so not well calibrated.

It was produced by the old self-review question:

> Review recent decisions and calibration. Return … `<what the record shows>` …

with the `History` and `Calibration` tools. It is a journal summary plus a calibration
summary, not an independent audit.

### 10.1 "Repeated holds due to no two-channel agreement"

This is a causal claim taken from the journal's own dominant phrase. The journal does
show repeated holds; it does not prove that "no two-channel agreement" was the true
cause. The ETH cycle at 15:45 is a counterexample: the code found two long votes and
would have allowed the trade. The memo repeats the Queen's narrative, not the code's
arithmetic.

### 10.2 "Opportunities 0.69-0.94 with confidences 0.11-0.67"

The ranges are accurate. The last seven perception rows are:

| time | opportunity | confidence |
|---|---|---|
| 15:00 | 0.94 | 0.66 |
| 15:13 | 0.94 | 0.67 |
| 15:15 | 0.90 | 0.55 |
| 15:30 | 0.69 | 0.11 |
| 15:45 | 0.82 | 0.31 |
| 15:59 | 0.86 | 0.41 |
| 16:00 | 0.84 | 0.38 |

All opportunities clear the 0.5 gate. The gate uses **opportunity**; confidence is
recorded, not gated. The code's `perception.rs` sets `opportunity` from the
`"opportunity"` probability and `confidence` from the Choice's confidence field. They
are not the same quantity, and they are not on the same scale: the 0.00-opportunity
rows on 2026-11-01 have confidence 1.00 because the winning label is `no_edge`.

The memo juxtaposes them as a range, which invites the Queen to read "confidence
0.11" as a reason to hold even though opportunity 0.69 passed the gate. That is a
semantic hazard: the code deliberately removed the confidence clause because it
gated the same question twice. The memo re-introduces it as narrative.

### 10.3 "7 samples, mean Brier 0.292 … not well calibrated"

The arithmetic is right: 7 samples, mean Brier 0.292; 0.72->0 contributes 0.5184 and
0.6->0 contributes 0.36. The qualitative conclusion is plausible but statistically
thin: seven samples, two overconfident misses. The code's supersedure gate requires
`brier >= 0.35` and `samples >= 5`; 0.292 does not fire it. The self-review says "not
well calibrated" while the deterministic evolution gate says "not degraded enough."
That is a second authority mismatch.

The playbook says "size down when calibration shows overconfidence," but the code's
`size_multiplier` uses only the count of agreeing channels. There is no
calibration-based size path. The memo's conclusion has no code action behind it.

### 10.4 The memo's own confidence

The self-review's judge confidence is **0.1993**: roughly 20% support for the finding.
The prompt does not render it. The memo reads as authoritative, while the flow memo
with confidence 0.9722 is the better-supported evidence. Task 1 of the plan shows both
confidences and labels the self-review as `[META: not a trade channel]`.

### 10.5 Net effect

The memo is a low-confidence meta-review that:

- reifies the journal's hold narrative;
- pairs the perception gate metric with a different confidence metric;
- reports a real but small-sample calibration weakness;
- reads as a reason to hold, not a reason to check the code's count.

It is not one of the three trade channels, and `evidence_report` ignores it. Its
placement at the start and end of the prompt gives it more authority than its
confidence supports. The plan's Tasks 1 and 4 address the confidence and the journal
echo; Task 5 should add the opportunity/confidence sentence. The Brier threshold and
calibration-based sizing remain a separate policy decision.

## 11. Live verification

The plan was implemented in commits `b5fda03` … `57f98d6`; playbook v3 was activated
at 16:11 UTC. The 16:15 UTC cycle (`data/traces/20261102-161529-616728.json`) was the
first deep prompt from the new code.

The prompt contained:

```text
EVIDENCE (code arithmetic; an opposing channel is not a veto):
- BTCUSDT: long=[price-structure] short=[positioning, price-structure] | long=TooWeak short=Allow
```

and the self-review line was labeled:

```text
- self-review [META: not a trade channel] (confidence 1.000)
```

The self-review memo itself had changed from the old journal summary to calibration
numbers only:

```text
7 samples, mean Brier 0.2923, hit rate 3/7=0.4286, mean predicted 0.5957;
predicted exceeds realized, so over-confident.
```

The Queen proposed a small BTC short and wrote:

> 2 channels agree (positioning positive funding + price structure lower lows/lower
> high). RSI 22 oversold is opposing channel (washed-out long setup) but not a veto
> per rules.

The code vetoed the order with `below_min_notional`; the evidence count was no longer
the binding constraint. The Queen had the code's count, used it, and treated the
opposing reading as an opposition rather than a veto. The remaining failure was
position size, not evidence visibility.

## 12. The `below_min_notional` follow-up

The veto was arithmetic, not a bad proposal. BTCUSDT's venue minimum is **50 USDT**
from `exchangeInfo`. The Queen proposed exactly `size_usd=50`. The two-channel quorum
multiplier then halved it to **25**, and `physical_validate` correctly rejected 25 as
below the venue's 50 floor. The code created the invalid size itself.

The fix in `src/agent/loop.rs` floors the clipped size at the venue minimum when the
Queen's original size was already at or above that minimum:

```rust
let floor = venue_view.min_notional(&coin);
intent.size_usd = Some(if clamped < floor && size >= floor {
    floor
} else {
    clamped
});
```

It never raises the order above the Queen's own `size_usd`. If she proposes a size
that is already below the venue floor, the original clamp stands and
`physical_validate` still reports `below_min_notional`. The regression test is
`quorum_clamp_keeps_a_valid_order_at_the_venue_minimum` in `tests/loop.rs`; it fails
before the fix with zero orders and passes after it with a 50 USDT order.

The 16:30 UTC cycle did not exercise the new floor: the Queen held again and wrote
*"No two-channel agreement anywhere in the universe"* while the same prompt contained
`short=Allow`. The min-notional path is pinned by the test, but the next live order is
still blocked by the journal echo. That is the policy fork from section 9, not the
sizing bug.
