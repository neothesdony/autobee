# News direction becomes a Score

Status: accepted. Decided 2026-11-21. Supersedes the direction-noul clause of ADR 0008.

Context: ADR 0008 required both direction nouls to name their two sides, because a
bare "is this bullish?" noul can answer "no" for every state at confidence 1.0.
That shape also collapses a feed to a single yes/no probability, so the macro
read stored 0..1 while the per-coin read stored a signed -1..1 direction: one
field name, two units.

Decision: the news direction question becomes a 5-level `Score`
(`NEWS_DIRECTION_LEVELS` in `agent::questions`), scored for its expected value and
then signed with an abstain band (`NEWS_DIRECTION_ABSTAIN = 0.25`). The score
levels name both sides and a neutral middle, so the two-sides rule of ADR 0008
is preserved in the rubric rather than in noul criteria. `direction_criteria`
and `macro_direction_criteria` (labels.rs) are removed; the rubric now lives in
`NEWS_DIRECTION_LEVELS`.

Consequences: the question text and encoding changed, so pre-change archived
macro `sentiment` values (0..1) are not comparable with the new signed values;
do not pool them across the change. The abstain band needs its own calibration
sweep before it moves real flow votes.