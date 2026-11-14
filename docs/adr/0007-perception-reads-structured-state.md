# The perception gate reads a structured state

Status: accepted. Decided 2026-11-14 after a live investigation of the gate.

Context: the perception gate skipped a flat, unscheduled tick when a single-shot judge read "no edge".
It sent the judge this state, built with `format!` and `{:?}`:

```
equity=2808.94 free_margin=2808.94 positions=0 marks={"BCHUSDT": 219.96, ...}
```

and asked a two-label Choice, `opportunity` / `no_edge`. The live journal for one run read
`opportunity=0.00 confidence=1.00 flags=[]` four ticks in a row, and the log showed the wire answer
was exactly `{"opportunity": 0.0, "no_edge": 1.0}`.

Two defects sat behind that reading, and neither was in the gate's arithmetic.

The state carried no structure, no flow, no funding and no news: price levels alone cannot name an
edge. It also had no stable encoding. `marks` is a `HashMap`, so its `Debug` output is the map's
iteration order — arbitrary, and different on every rebuild and every restart.

The checkpoint was the second defect. `LAYA_MODEL=laya-beebots-futures` is beebots' fine-tune
(`laya-beebots-binance-futures` in its own policy) of a 74-label **strategy chooser**: ADAPT, APE,
BAIL, CLOSE, DIP, HOLD, LONG, PIVOT, RIDE, SHORT, USE. `opportunity` and `no_edge` are not in its
training vocabulary, and a beebots JSON market block is not this state. On its home menu it answers
coherently (TREND_SHORT 0.46, MEAN_REVERSION_LONG 0.01, KEEP 0.53); asked this question it saturates
or flips.

The measurements that settled it, all replayed against the live server and bit-deterministic:

- The 01:15 state reads 0.9196 and the 02:15 state reads 0.0021. The states differ by a few tenths of
  a percent of price.
- The same six marks, keys reversed: 0.0759 versus 0.9979. The same ten marks as sorted JSON versus
  reversed: 0.0001 versus 0.2628.
- The old gate passed a literal coin flip: the journal at 02:01:49 records
  `opportunity=0.50 confidence=0.00 flags=["opportunity"]`, because `0.50 < 0.5` is false.

## Decision

The gate keeps a judge, but the state it reads and the rule that fires are code-owned.

- The state is `PerceptionState`: typed, `Serialize`, with the account, a `BTreeMap` of marks as
  decimal text, one `TapeRow` per sensed coin (structure, flow, funding), and the newest headline
  titles. `serde_json` sorts object keys, so the encoding does not depend on map iteration order.
  No map is formatted with `Debug` into a prompt.
- The reading carries the label it chose and that label's own probability (`answer_confidence`).
  `confidence` is `1 - H(p)/log(k)`, a shape of the distribution, and is recorded, never gated on.
- A veto is `label == "no_edge"` **and** `answer_confidence >= gate`. A 0.5/0.5 reading never vetoes
  at any gate above 0.5.
- A veto must survive a second reading with both encodings perturbed: the tape and news reversed, and the
  two options offered in the other order (Laya's docs say labels pull the answer). A failure, an error,
  or a different verdict means no veto. The confirm is asked only when the first reading would veto, so
  the common path still costs one call.
- The exact state and the confirmed verdict are archived, so a threshold can be fitted from real
  readings instead of guessed.
- `AGENT_PERCEPTION_GATE` defaults to `0.7`; `AGENT_PERCEPTION_COINS` (6) bounds the structure read
  and `AGENT_PERCEPTION_HEADLINES` (12) bounds the feed.

Alternatives rejected: a code-owned screen over the channel arithmetic (correct, but it duplicates
the scan above the deep loop and was not the owner's call); running the fine-tune in distribution
(largest change, imports beebots' menu vocabulary); removing the gate (every tick pays the Queen's
tokens, which is what the gate exists to avoid).

## Consequences

The measurement is a failure, and it is recorded as one. `eval_judgments docs/eval/perception.json`
grades ten logged states against the engine's own EVIDENCE arithmetic — `opportunity` when any coin
carried two agreeing voting channels, `no_edge` when every name read `TooWeak`. Result: `tau=0.85`,
`acc_hold=0.00`, `auc_hold=0.00`, `auc_all=0.19`. The checkpoint's P(opportunity) is anti-correlated
with the engine's screen on this sample.

So the gate remains unvalidated, and the rule is written to be narrow for that reason: it fires only
on a label it can name, at a probability it can state, in two encodings, while flat and between
reviews. A wrong veto now costs one event cycle, not the engine. The next step is more labelled
states, not a lower threshold — and if the checkpoint still cannot separate them, the judge leaves
the gate.

The gate now pays a bounded structure read: two candle calls per sensed coin per tick. That is the
price of giving it something to read. `AGENT_PERCEPTION_COINS` is the knob if the venue calls matter
more than the coverage.

The measurement's labels come from history and its states are the pre-change encoding. It answers
"can this checkpoint separate the two classes", not "is the new encoding better". A second dataset,
captured from the archived `state` field, is what would answer the second question.
