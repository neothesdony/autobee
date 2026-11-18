# Laya labels: what the judge is asked, and where it can silently disagree

Analysis of every label AutoBees sends to the Laya judge, against the label rules in the Laya
`questions-and-answers` guide. Read with ADR 0007 (the checkpoint is a 74-label strategy chooser,
not this task) and `PORT-CANDIDATES-BEEBOTS.md` §6 (which says label aliasing is not needed).

## What a label is on this wire

A `choice` question's `criteria` is an ordered map `label -> description?`. The label is returned
verbatim; the description is the text the model reads. A `null` description renders the label
alone. Order is positional and is part of the question's identity.

A `noul` question's `criteria` is `{"true": ..., "false": ...}` — this is the option-relabeling
map, so a `noul` *does* have labels even though they are two.

From the guide: "a bare `{"a": None, "b": None}` gives it nothing to distinguish the options";
"labels move the answer, in both directions"; and a `noul` asking whether something is "positive"
can answer no for every state at confidence 1.0, with naming the two options as the documented
remedy.

## Inventory

| Call site | Type | Labels | Descriptions | Order | Second read |
|---|---|---|---|---|---|
| `perception.rs:279` (`perceive`) | choice | `opportunity`, `no_edge` | none | fixed | flipped (`loop.rs:899`) |
| `perception.rs:182` (`judge_news` ranking) | choice | headline titles verbatim | none | feed, unbounded count | none |
| `perception.rs:222` (`judge_news` direction) | noul | implicit true/false | none | n/a | none |
| `tools.rs:766` (macro sentiment) | noul | implicit true/false | none | n/a | none |
| `questions.rs:47` (guard) | noul | true/false described | clauses | n/a | batch |
| `questions.rs:147` (contract) | noul | true/false described | clauses | n/a | batch |
| `eval_judgments.rs` | choice/score | described, rotated | yes | rotated | eval only |

`HttpJudge::choice` (`perception.rs:418`) maps every label to `Option<JsonContent>::None`, so the
wire for the gate is `{"opportunity": null, "no_edge": null}`.

## Findings

1. **The gate's labels are out of the resident checkpoint's vocabulary.** ADR 0007 records that
   `laya-beebots-futures` is a 74-label strategy chooser (ADAPT, APE, BAIL, CLOSE, DIP, HOLD, LONG,
   PIVOT, RIDE, SHORT, USE, TREND_SHORT, MEAN_REVERSION_LONG, KEEP) and that `opportunity` /
   `no_edge` are not in it. The port table's "no aliasing needed" is the premise that ADR
   disproves, not a finding about this codebase.

2. **An unknown label is read as an opportunity.** `vetoes` is `label == "no_edge" &&
   answer_confidence >= gate`, and everything that is not a veto sets `flags = ["opportunity"]`.
   A server answer of `KEEP`, `No_Edge`, or `no edge` therefore reaches the deep loop as if the
   gate had approved, with `opportunity = 0.0` and no indication that the label was never offered.
   There is no membership check and no canonicalisation.

3. **No runtime `choice` option carries a description.** The guide says a bare label pair gives the
   model nothing to distinguish the options. The eval harness in the same repo writes descriptions
   (`role_labels`, `eval_judgments.rs:152`); production does not, so the gate's negative result was
   measured on the weaker encoding.

4. **The news ranking uses title text as its label identity.** `Question::choice` collects into an
   `IndexMap`, so two feeds carrying the same title collapse into one option and one probability,
   while the relevance filter then keeps both copies. The option count is unbounded
   (`candidate_headlines` has no cap; one live read had 54 of 206 headlines naming Bitcoin), and
   the guide says quality degrades past roughly 20 options and that a threshold fitted at one
   option count does not transfer. `NEWS_RELEVANCE_THRESHOLD = 0.5` is a different operating point
   at k=3 and k=40.

5. **The two direction nouls are the documented polarity failure shape.** `"…bullish for {coin}?"`
   (`perception.rs:225`) and `"Is the overall sentiment … bullish?"` (`tools.rs:769`) send no
   labels at all. The guide's #1244 is this exact shape, and naming the two options is its
   documented remedy. This is the live need the beebots `laya_labels.ts` idea addresses.

6. **Eval and production label text drifted.** Production `GUARD_NO_MEANING` is "a discretionary
   guideline the Queen may follow or ignore"; eval uses "advice, an observation, or a guideline
   the trader applies". Different label text is a different question, so a τ tuned on the eval
   wording does not transfer to the runtime question — including `CONTRACT_YES` and the planned
   `LESSON_VETO_THRESHOLD`.

7. **No label -> engine term mapping exists.** `Perception.label` is a `String` compared to
   literals in three files. A closed type with a strict parse is what makes (2) impossible and what
   a label table is for.

## What this analysis does not decide

Whether to keep `laya-beebots-futures` and map its strategy menu onto engine terms, or replace it
with a checkpoint whose vocabulary matches the question. That is the owner's call (ADR 0007's
consequences), and it changes what the gate *means*; it is not a labelling fix.

## What the plan adopts

A code-owned label table: described options on every `choice`, a closed perception label whose
unknown is no judgment, index labels for the news ranking (cap 12, deduplicated), named true/false
sides on both direction nouls, and one table shared by runtime and eval.

## Addendum 2026-11-18: the checkpoint's own label rules

Read against Laya's README after the first implementation. Four rules are sharper than the skill
guide, and two change a decision above:

1. **A criteria-less `noul` is a documented failure on the English checkpoint.** "A `noul` with no
   `criteria` renders one generic option pair for every state … On `laya` that pair carries the
   whole decision, so it answers `no` whatever the state — give a `noul` criteria if you need it to
   discriminate." Finding 5 was therefore the worst documented shape, not merely a questionable
   one. It also means `workers.rs:306` — the worker memo's confidence read — is a fourth site, not
   covered by the inventory above.
2. **`choice` labels must not be boolean words.** "Choice keys are rendered verbatim, and the
   current checkpoints can follow labels such as `true`/`false` or `yes`/`no` instead of the option
   descriptions." `opportunity`/`no_edge` and `h1..hn` comply.
3. **Option text shares a token budget.** Per option, `max(4, (head_max_len - 16) / k)`; `head_max_len`
   is 192 on the English checkpoint. At `k = 12` that is ~14 tokens per option, so long headlines are
   trimmed into each other; at `k = 8` it is ~22. The news cap is therefore 8, not 12.
4. **Option order moves the answer on every published checkpoint** (all stay on the sequential
   layout; identical option text still yields a position-driven logit spread). The confirm's flipped
   order is legitimate. The stronger countermeasure is averaging every rotation in one forward
   pass — recorded as an option, not adopted.

Also relevant: `laya.Agent(vegaml=True).fit(rows)` fits a per-question logistic head on frozen
features in seconds (floor ≈ 5 rows per option, plus a quarter held out), which is a cheaper
specialisation path than `laya-train` — but it is served by `laya.Agent`, not by the
`/v1/systemone` endpoint the engine speaks.

