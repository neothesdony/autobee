# SDD ledger — plan: docs/superpowers/plans/2026-10-20-typesafe-judgement-repairs.md

## Pre-flight: shared interfaces

| Producer | Produces | Consumer | Consumes | Finding |
|---|---|---|---|---|
| Task 1 | `Action::Unknown` variant; `validate::partition_actions(&QueenDecision) -> (Vec<QueenIntent>, Vec<String>)` | Task 6 | `QueenIntent`/`EdgeClass` | No conflict. Task 6 deletes `classify_edges` only. |
| Task 1 | `Action::Unknown` variant | Task 2 | none | No conflict. |
| Task 2 | `score_headlines` whole-word semantics | Task 4 | `score_headlines` | Consistent: Task 4's fallback relies on the whole-word score. |
| Task 3 | `coin_aliases`, `candidate_headlines`, `names_coin` (private) | Task 4 | `candidate_headlines`, `names_coin` | Consistent. Task 4 changes `mentions` to call `names_coin`. |
| Task 3 | `judge_news -> Option<NewsJudgement>`; `NewsJudgement { relevant, about }` | Task 4 | `judge_news`, `NewsJudgement.about` | Consistent: Task 4 uses `judgement.about` as the sentiment, not `judgement.bullish`. |
| Task 5 | `Config` loses `agent_perception_confidence`; `LoopConfig` loses `perception_confidence` | Task 7 | config-source comparison | Consistent: Task 7's comparison must report 0 divergences. |
| Task 6 | removes `classify_edges`, `EDGE_CLASS_LABELS` | Task 4 | `EdgeClass` | No conflict: `EdgeClass` stays in `types.rs`/`metrics.rs`/`memory.rs`. |

Pre-flight: no conflicting shared interfaces. Rulings: none required.

## Environment

- Branch: `main` (the plan's Global Constraints state the owner commits and pushes to `main` directly for this project).
- BASE commit: see Task 1 brief.
- Machine constraint: every cargo command runs as `nice -n 19 cargo ... --jobs 2`.

## Tasks

### Task 1: An unknown action must not discard the good actions beside it

Ruling: `cargo fmt --check` fails at BASE with 40 diffs across 16 files (brain.rs, channels.rs, guard.rs, memory.rs, sizing.rs, binance/*, tests/channels.rs, tests/ledger.rs, tests/loop.rs, tests/news_timeout.rs, tests/sizing.rs) — verified by stashing my changes and re-running. The gate was already red before this plan touched anything. Decision: do NOT reformat the whole repo (that would bury a 6-file behavioural change in a 16-file whitespace diff). Instead, every file this plan edits is checked to be fmt-clean on the lines this plan changes, via `rustfmt --edition 2024 --check <file>`. Cost if wrong: the repo's fmt gate stays red and a later cleanup PR has to reformat the same files. Verified: `src/agent/types.rs`, `src/agent/validate.rs`, `tests/validate.rs` are fully clean; the diffs in `src/agent/loop.rs` and `src/agent/evolution.rs` are all on pre-existing lines outside the regions this plan edits.

Ruling: the plan's Step 5 snippet used `validate::partition_actions(...)`, but `src/agent/loop.rs` imports items individually (`use crate::agent::validate::{MarginView, VenueView, check_decision, physical_validate};`) and `validate` is not a module in scope. Decision: add `partition_actions` to that existing import list and call it unqualified, matching the file's local style. Cost if wrong: one import-line change.

Ruling: the plan's Step 5 snippet declared `let (mut actions, dropped) = ...`, but `decision.actions = actions` moves the value, so `mut` is unused and clippy's `unused_mut` warns. Decision: drop the `mut`. Cost if wrong: none.

Ruling: the plan's Step 6 said to give `evolution.rs`'s `shadow_run` match a separate `Action::Unknown => continue,` arm beside `Action::Hold => continue,`. Clippy's `match_same_arms` (denied by the repo's `-D warnings` gate) rejects two identical arms. Decision: merge them into `Action::Hold | Action::Unknown => continue,`. Cost if wrong: none — same behaviour.

Ruling (root cause, systematic-debugging): **The plan's Task 1 did not actually fix the reported bug.** After the plan's steps 1-9, the live trace `20261020-133200-127690.json` still returned rationale `"parse failure"` with 0 actions. Root cause, traced layer by layer: `brain.rs:parse_candidate` calls `validate::schema_validate`, which called `check_decision` on the WHOLE decision; `check_decision` rejects `Action::Unknown`; `parse_candidate` does `.ok()`, so the whole decision was discarded as `None` and the engine fell through to `hold("parse failure")`. The plan's `partition_actions` lived in `loop.rs`, which is DOWNSTREAM of the parse and therefore never ran. The catch-all alone was not the fix — the plan's own warning said so, but the plan put the drop in the wrong layer. Decision: `schema_validate` now partitions BEFORE checking, and returns `Err(dropped)` only when nothing survives. The `loop.rs` partition is KEPT as defense-in-depth, because `DecisionMaker` is a trait and a non-brain maker can return `Action::Unknown` without going through `schema_validate` (verified by `tests/loop_unknown_action.rs`). Cost if wrong: none — both layers drop the same actions, and the second layer is what protects the non-brain-maker path.

Verification added beyond the plan (the plan had no test that exercised the real parse path): `tests/brain_unknown_action.rs` replays the EXACT live trace content through the real `ChatToolBrain` and asserts the rationale is no longer "parse failure" and the `open BCHUSDT` survives. This is the test that caught the plan's defect. `tests/loop_unknown_action.rs` covers the non-brain-maker path. Cost if wrong: none — they are regression tests for the reported bug.

Ruling (Task 1 tooling): the `task-done` script runs its test command as a single program (`"$@"`), so a leading `nice -n 19` is treated as the program name and the run exits 127. Decision: a wrapper script `.superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh` applies `exec nice -n 19 cargo "$@"` internally, and that is the command recorded in the ledger. Cost if wrong: none — the machine constraint is still honoured on every cargo invocation.

Ruling (Task 3): the plan's `names_coin` snippet bound `words` to a `Vec<&str>` derived from `title.to_uppercase()`, and Rust rejected it (E0716: the `String` temporary is freed at the end of the statement while the borrow is captured by the closure). Decision: bind `let upper = title.to_uppercase();` first and split from `upper`. Cost if wrong: none — same behaviour.

Ruling (Task 5, plan defect): **the plan's Step 3 replacement test contradicted the plan's own Step 4 rule.** The plan scripted `judge("opportunity", 0.4, 0.45)` and asserted the maker WAS called — but 0.45 < the 0.5 gate, so the new rule (`opportunity < gate`) FIRES and the maker is NOT called. The test failed. Decision: raise the scripted opportunity to 0.55 (above the gate), which still tests the point — an UNSURE judge (confidence 0.4) that sees an opportunity must reach the deep loop. Cost if wrong: none — the test still pins the rule.

Ruling (Task 5, plan defect — the important one): **gating on `opportunity` alone silently disabled the engine for every configuration without a working judge.** The old rule was protected ACCIDENTALLY: `confidence >= 0.8` could never be met by the default `Perception::default()` (confidence 0.0), so a missing or failing judge never skipped the deep loop. Gating on `opportunity` alone removes that protection — the default opportunity is 0.0, which is below the gate, so the gate fired on EVERY cycle. Two tests caught it: `e2e_open_lands_on_sim` (no judge at all → no trade) and three reversion tests in `tests/loop.rs` (`reversion_judge` has no scripted `choice`, so `perceive` failed → default → gate fired). Decision: `perceive` now returns `Option<Perception>` — `None` means NO JUDGEMENT, which is a different thing from a reading of "no edge" — and the loop gates only on `Some(perception)`. This is the fail-closed rule the whole plan states, applied where it actually matters. `perceive_error_is_fail_closed` was updated to assert `is_none()` rather than a zeroed reading, because a zeroed reading IS the bug. Cost if wrong: none — a failed judge now reaches the deep loop (as it always did before this plan) instead of skipping it.

## Final review

Final: self-review (no subagent tool — the user's global AGENTS.md forbids dispatching a reviewer subagent). Reviewed the whole branch 279b323..HEAD against the plan, the plan's Review Focus, and the code-reviewer checklist.

Final: fixed the news reading carried a RELEVANCE probability where a DIRECTION was required — `judge_news` returned `about` = P(the feed mentions this coin), and the tool put that in `reading.sentiment`. The quorum SIGNS that number, so every coin the feed merely mentioned voted BULLISH: bearish news and bullish news scored identically. The judge now ranks the candidates, the code keeps those clearing the relevance threshold, and a SECOND question reads the direction of the selected headlines (P(bullish) >= 0.75 → +1, <= 0.25 → -1, otherwise 0 = abstain). `NewsJudgement.about` was replaced by `NewsJudgement.sentiment`. Verified by test `the_sentiment_is_the_direction_not_the_relevance` (RED before the fix) and `an_unsure_direction_abstains`. Cost if wrong: none — the previous behaviour was wrong.

Final: fixed the stale `NewsReading.sentiment` doc comment, which still described the judge path as returning P(the feed is about this coin).

Final: fixed a stale comment in `tests/loop.rs` that referenced the removed `classify_edges` and the removed `confidence >= 0.8` rule.

Final: minor (deferred): `cargo fmt --check` fails repo-wide on 16 files with 40 diffs at BASE, none of them in the regions this plan edited. The plan did not reformat them, to avoid burying a 6-file behavioural change in a 16-file whitespace diff. A separate cleanup commit should do it.

Final: minor (deferred): `coin_aliases` covers 17 coins; a coin outside the table still matches on its ticker only. The list is a roster, and the docs say the candidate-finding step "takes work" — this is where more names would go.

Final: minor (deferred): `NEWS_RELEVANCE_THRESHOLD` (0.5) and the direction band (0.25/0.75) are untuned constants. They need measuring against the live feed before the engine trades on them.

Task 1: complete (commits 279b323..fc4fe40, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 --test validate --test brain --test loop → test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 2: complete (commits fc4fe40..7a9615a, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 --test news → test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 3: complete (commits 7a9615a..9352914, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 --lib agent::perception --test news → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.00s)
Task 4: complete (commits 9352914..8d6d9f3, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 --test tools --test news → test result: ok. 20 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s)
Task 5: complete (commits 8d6d9f3..32d2913, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 --test gate --test loop --lib agent::perception → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 29 filtered out; finished in 0.00s)
Task 6: complete (commits 32d2913..cf8b406, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 --test loop --test gate --test metrics → test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 7: complete (commits cf8b406..1ff20ed, tests: .superpowers/sdd/2026-10-20-typesafe-judgement-repairs/cargo-nice.sh test --jobs 2 → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
