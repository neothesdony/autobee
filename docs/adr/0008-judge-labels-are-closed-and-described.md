# Judge labels are closed and described

Status: accepted. Decided 2026-11-18.

Context: every `choice` question the engine sent carried bare labels. `HttpJudge` mapped each label
to a `null` description (`perception.rs`), so the perception gate's wire was
`{"opportunity": null, "no_edge": null}`, and the news ranking offered the headline titles
themselves as labels. Laya's own guidance is that the description is what the model reads and that
"a bare `{"a": None, "b": None}` gives it nothing to distinguish the options". Two `noul`s — the
per-coin news direction and the macro sentiment read — sent no option labels at all while asking
whether the news was "bullish", which is the documented shape (Laya #1244) that can answer no for
every state at confidence 1.0.

The perception label set was also open. `Perception::vetoes` tested `label == "no_edge"`, and every
reading that was not a veto set `flags = ["opportunity"]`. A server or fine-tune answer of `KEEP`,
`No_Edge`, or `no edge` therefore reached the deep loop as if the gate had approved, with no
indication that the label was never offered. ADR 0007 records that the resident checkpoint's
vocabulary is a 74-label strategy menu, so an out-of-vocabulary answer is not hypothetical.

Decision: one code-owned table, `agent::labels`, holds the vocabulary.

- `Judge::choice` takes described `ChoiceOption`s, so a bare label cannot be sent.
- The perception label is `PerceptionLabel`; an answer that does not parse is no judgement
  (`None`), never an opportunity.
- The news ranking labels the position (`h1..hn`) and puts the headline in the description,
  deduplicated and capped at `NEWS_MAX_OPTIONS` (12).
- Both direction `noul`s name their two sides.
- `eval_judgments` builds its guard and perception probes from the same table, so a threshold
  measured there is measured on the runtime question.

Consequences: the questions changed, so the gate's pre-change measurements — the archived states,
`tau=0.85`, `auc_all=0.19` in ADR 0007 — are on the old encoding and are not comparable with a new
run. Re-tune with `eval_judgments` on states archived after the change before trusting a threshold;
do not lower `AGENT_PERCEPTION_GATE` to compensate. An unknown label now costs one deep loop
instead of silently approving. Mapping the checkpoint's 74-label menu onto engine terms remains
the owner's decision and is not part of this one; this ADR makes the labels closed and described, not
in distribution.
