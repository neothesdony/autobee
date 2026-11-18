# Signed news judgments and a lesson gate Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the crypto news path speak one signed −1..+1 direction on every path, give the flow channel a magnitude-preserving Score judgment instead of a thresholded yes/no, close the coin-mention blind spot with a bounded judge supplement, and put a first (advisory-by-default) check on the one write path that has none: `lesson_write`.

**Architecture:** The engine already talks to the local Laya decision server (`laya-beebots-futures`) through the TypeSafe wire protocol (`POST /v1/systemone`) behind the `Judge` trait. This plan extends that trait with a batched `score`, routes the news direction question through it, unifies the three `sentiment` producers on one signed scale, and wires the existing contract-Nouls into `LessonWrite` behind `AGENT_LESSON_GATE` (default `flag`: journal, never refuse). Every judgment fails to the path that exists today, and no code path in this plan gates money on a judgment; only `AGENT_LESSON_GATE=refuse` can refuse, and only a community-calibrated Noul can trigger it.

**Tech Stack:** Rust 2024 / rustc 1.85, `typesafe-sdk = "0.3"`, `rust_decimal`, existing `Judge`/`HttpJudge` in `src/agent/perception.rs`, the local Laya server as the only judge backend.

**Spec:** `docs/ANALYSIS-2026-11-12-typesafe-judgment.md` — §5 (news relevance/alias table), §6 (news direction as Score), §2&3 (lesson write gate, adopting only the `flows_as_veto` rule), "Incidental findings" (macro `sentiment` scale bug). The same doc's live-probe results are binding: the local Laya judge cannot separate engine-enforced rules from trading rules, so nothing in this plan refuses on an uncalibrated Noul by default.

## Global Constraints

- `Cargo` builds and tests respect the 50% CPU/RAM limit: always `cargo test --jobs 2` (and `cargo clippy --jobs 2` where used). Copy-pasted commands below already include it.
- Rust edition 2024, `rust-version = "1.85"`, `[lints.rust] unsafe_code = "warn"`, `[lints.clippy] pedantic = "warn"` — keep both clean; no new `unsafe`.
- No new dependencies. `typesafe-sdk 0.3.0` provides `Question::score(instructions, criteria)`, `SystemOneResponse::score`, and `ScoreAnswer { score, confidence, probabilities: IndexMap<u32, f64> }` keyed by level index in wire order.
- **Jev = Laya.** Every judge call in this plan goes through the existing `HttpJudge` against the local Laya server (`LAYA_BASE_URL`, `LAYA_MODEL`). `api.typesafe.ai` is not used anywhere in this plan.
- A judge error is never an answer. Every new judgment has a defined fallback to today's behaviour; the two exceptions are fail-closed refuse paths that exist only under `AGENT_LESSON_GATE=refuse` and `AGENT_LESSON_GATE` error handling in `refuse` mode (Task 4).
- Every persisted or journalled string is written through `crate::redact::redact` (`append_journal` does this internally — never bypass it).
- Glossary terms from `GLOSSARY.md`: a code refusal is a **Rejection** (stable reason code, journalled as a code veto); a judgment is a **signal**, never a veto.
- Journal kinds are snake_case strings; the new kind introduced here is `lesson_flag`.
- Conventional commit subjects as in `git log`: `feat(agent): …`, `fix(agent): …`, `test(agent): …`, `docs: …`.
- The `mentions` count is code-owned. Nothing in this plan lets a judgment increment it.
- Any step that contacts the Laya server is marked **[live]** and requires the operator's explicit go-ahead before it runs; the text sent is stored public/project text, never live account state, and never `api.typesafe.ai`.

## Review Focus

1. **Bimodal Score distributions.** A 50/50 split between two non-adjacent levels shows a mid-scale `position` but no confidence in "no directional view"; the code must read `probabilities`, never `position`. → Task 2 pins this with `the_ev_reads_the_distribution_not_the_tick_position`.
2. **Judge down in `flag` mode.** Lesson write succeeds, `lesson_flag` row records `outcome=error`, no panic, no refusal. → Task 4.
3. **Supplement must not inflate `mentions`.** Judge-relevant headlines for a coin the alias table missed stay visible to the Queen (`items`) but cannot open the flow vote, which stays gated on code-counted mentions. → Task 5 pins this with `the_supplement_does_not_move_the_mention_floor`.
4. **Zero candidates, zero calls.** Empty feed or a coin with no alias hits *and* no judge hits gets `sentiment = None` behaviour exactly as today; the judge is not asked zero questions with an empty state. → Task 5 pins this with `no_candidates_no_calls`.
5. **`refuse` mode is fail-closed, `flag` mode is fail-open.** Judge error under `refuse` refuses the write with `judgment unavailable`; the same error under `flag` succeeds and journals the error. → Task 4, both tests.
6. **Macro read is sector-wide, not BTC.** The macro Score reads the joined feed as the market's direction; it is signed consistently but is not coin evidence and must carry `source` naming its path. → Task 3 pins scale and field name only, and the doc comment says sector-wide is intended.
7. **Empty joined headlines.** An empty feed must not reach the judge with an empty state and must not produce NaN: sentiment 0.0 via the keyword path with `source = "keyword"`. → Task 3 guard + test.

---

### Task 1: `Judge::score` — the trait grows a fifth primitive

**Files:**
- Modify: `src/agent/perception.rs` (after the `NoulOutcome`/`ChoiceOutcome` block, ~line 26; the `Judge` trait, ~line 57; `impl Judge for HttpJudge`, ~line 366; `impl Judge for FakeJudge`, ~line 532; `impl Judge for LabelJudge`, ~line 737)
- Modify: every test-side `impl Judge for` (the compiler finds them; today they are `tests/gate.rs:118` `SeqJudge`, `tests/news_tool.rs` `ScriptedJudge`)
- Test: `src/agent/perception.rs` unit tests (the `mod tests` in the same file)

**Interfaces:**
- Consumes: `typesafe_sdk::{Client, Question}`; `response.score("q")` returning `Result<&ScoreAnswer, typesafe_sdk::Error>`; `ScoreAnswer.probabilities: IndexMap<u32, f64>` keyed by level index.
- Produces:
  ```rust
  /// One calibrated position on a described scale. `probabilities` is in
  /// wire order (level 0 first), exactly as the levels were sent.
  #[derive(Debug, Clone, Default)]
  pub struct ScoreOutcome {
      pub probabilities: Vec<f64>,
  }

  async fn score(&self, state: &str, instructions: &str, levels: &[&str]) -> Result<ScoreOutcome, String>;
  ```
  on the `Judge` trait (required, not defaulted — a judge that cannot score must not silently answer "no view").

- [ ] **Step 1: Write the failing unit test in `src/agent/perception.rs`'s test module**

  ```rust
  #[test]
  fn a_score_answer_collects_probabilities_in_level_order() {
      use typesafe_sdk::{Answer, ScoreAnswer, SystemOneResponse, Usage};
      let response = SystemOneResponse::new(
          "test",
          Usage::new(None, None),
          [("q".to_string(), Answer::Score(ScoreAnswer::new(2.0, 0.4,
              [(0, "l0"), (1, "l1"), (2, "l2"), (3, "l3"), (4, "l4")],
              [(0, 0.1), (1, 0.2), (2, 0.4), (3, 0.2), (4, 0.1)])))],
      );
      let outcome = collect_scores(&response, &["a", "b", "c", "d", "e"]).unwrap();
      assert_eq!(outcome.probabilities, vec![0.1, 0.2, 0.4, 0.2, 0.1]);
  }

  #[test]
  fn a_score_answer_with_a_missing_index_is_an_error() {
      // probabilities {0: 1.0} only — a positional gap is not a "no view".
      use typesafe_sdk::{Answer, ScoreAnswer, SystemOneResponse, Usage};
      let response = SystemOneResponse::new(
          "test",
          Usage::new(None, None),
          [("q".to_string(), Answer::Score(ScoreAnswer::new(0.0, 1.0,
              [(0, "l0")], [(0, 1.0)])))],
      );
      assert!(collect_scores(&response, &["a", "b"]).is_err());
  }
  ```

  (Same constructor shape as the `collect_nouls` tests in the same module. `ScoreAnswer::new` has the exact signature `(f64, f64, L, P)` with `L: IntoIterator<Item = (u32, C)>` — map the level indices with `0u32..` if integer literals mismatch.)

- [ ] **Step 2: Run to verify it fails**

  Run: `cargo test --jobs 2 --lib agent::perception::tests::a_score_answer -- --nocapture`
  Expected: FAIL — `collect_scores` does not exist.

- [ ] **Step 3: Implement `ScoreOutcome`, `Judge::score`, and `collect_scores`**

  In `perception.rs`: add the `ScoreOutcome` struct and `score` to the trait; implement on `HttpJudge` sending one `Question::score(instructions, levels.iter().copied())` and mapping through a new `collect_scores(response: &SystemOneResponse, levels: &[&str]) -> Result<ScoreOutcome, String>` that reads `response.score("q")`, then walks indices `0..levels.len()` requiring each from `probabilities`, returning them as a `Vec<f64>`. A missing index is an `Err` (a positional gap is not a "no view"). FakeJudge's `score` returns a scripted `ScoreOutcome` (add `score_probabilities: Option<Vec<f64>>`, falling back to a uniform distribution over the levels' length) or `Err` when its `err` flag is set. `LabelJudge` implements `score` with the same body shape as its existing `choice`. Test-side judges (`tests/gate.rs`, `tests/news_tool.rs`) get a one-line `score` returning `Ok(uniform over levels)` — existence is what matters there; they are never asserted on score values.

- [ ] **Step 4: Run to verify it passes**

  Run: `cargo test --jobs 2 --lib agent::perception`
  Expected: PASS, including the existing `collect_nouls` tests.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/perception.rs tests/gate.rs tests/news_tool.rs
  git commit -m "feat(agent): add a score primitive to the judge trait"
  ```

---

### Task 2: News direction becomes a Score with an expected-value vote

**Files:**
- Modify: `src/agent/questions.rs` (new constants + one function, alongside `CONTRACT_RULES`)
- Modify: `src/agent/perception.rs` (replace `news_direction`, lines ~147–155; update `judge_news`, lines ~220–244; update its unit tests, lines ~903–911)
- Test: `src/agent/perception.rs` unit tests; `tests/news_tool.rs` gains one assertion-only edit in Task 3, not here

**Interfaces:**
- Consumes: `Judge::score` / `ScoreOutcome` from Task 1.
- Produces:
  - `pub const NEWS_DIRECTION_LEVELS: [&str; 5] = ["strongly bearish", "bearish", "no directional view", "bullish", "strongly bullish"];` in `questions.rs`
  - `pub const DIRECTION_VALUES: [f64; 5] = [-1.0, -0.5, 0.0, 0.5, 1.0];` in `perception.rs`
  - `pub const NEWS_DIRECTION_ABSTAIN: f64 = 0.25;`
  - `pub fn direction_ev(probabilities: &[f64]) -> f64` — `Σ pᵢ·vᵢ`; returns 0.0 outside the 5-level shape (defensive; Task 1 already validates length).
  - `fn news_direction(probabilities: &[f64]) -> f64` — `direction_ev`, then `sign` if `|ev| >= NEWS_DIRECTION_ABSTAIN`, else `0.0` (using the same zero rule as `sizing::sign`).
  - `judge_news` asks `score(state, instructions, &NEWS_DIRECTION_LEVELS)` instead of `noul(...)`; `instructions` is `format!("What direction does the news in these headlines point for {coin}?")`.

- [ ] **Step 1: Write the failing tests in `src/agent/perception.rs`'s test module**

  ```rust
  #[test]
  fn a_bimodal_distribution_reads_its_expected_value_not_the_middle_tick() {
      // Equal mass on the two extremes: the tick position is the neutral
      // level, but the EV is 0.0 only by luck — craft a skewed bimodal case.
      let p = [0.45, 0.0, 0.10, 0.0, 0.45];
      assert!(direction_ev(&p).abs() < 1e-9);
      let p = [0.10, 0.0, 0.10, 0.0, 0.80];
      assert_eq!(news_direction(&p), 1.0);
      let p = [0.80, 0.0, 0.10, 0.0, 0.10];
      assert_eq!(news_direction(&p), -1.0);
  }

  #[test]
  fn the_ev_reads_the_distribution_not_the_tick_position() {
      // Uniform: EV 0.0, abstains — indistinguishable from genuine unsureness.
      assert_eq!(news_direction(&[0.2; 5]), 0.0);
      // A confident "no directional view" also abstains: |ev| < 0.25.
      assert_eq!(news_direction(&[0.0, 0.0, 1.0, 0.0, 0.0]), 0.0);
      // 0.8 on the neutral level plus 0.2 on bullish: EV 0.1 — still abstains.
      assert_eq!(news_direction(&[0.0, 0.0, 0.8, 0.2, 0.0]), 0.0);
      // Same news seen with lean: 0.5 bullish + 0.5 strongly bullish → EV 0.75.
      assert_eq!(news_direction(&[0.0, 0.0, 0.0, 0.5, 0.5]), 1.0);
  }
  ```

  Replace `an_unsure_direction_abstains` (the stale `news_direction(0.9) == 1.0` assertions, one test fn) with these two.

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --lib agent::perception::tests`
  Expected: FAIL — `direction_ev` not defined; old `news_direction` signature mismatch.

- [ ] **Step 3: Implement the constants, `direction_ev`, the new `news_direction`, and the `judge_news` call-site change**

  `judge_news` logs the level probabilities at debug (as it does today with `bullish`), passes the selected headlines' joined text as `state`, and on score failure takes the existing `?`/`None` path (caller falls back to the deterministic reading). Update the `NewsJudgement::sentiment` doc comment: the value is now the EV vote in −1..=1 plus the abstain band at 0, signed the same way in all three producing paths.

- [ ] **Step 4: Run to verify they pass**

  Run: `cargo test --jobs 2 --lib agent::perception`
  Expected: PASS. `tests/news_tool.rs` still compiles (Task 1 gave `ScriptedJudge` a uniform `score`); its macro assertions are rewritten in Task 3.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/questions.rs src/agent/perception.rs
  git commit -m "feat(agent): score the news direction and vote the expected value"
  ```

---

### Task 3: One signed scale for all three news readings (absorbs the macro 0..1 bug)

**Files:**
- Modify: `src/agent/tools.rs` (macro branch, lines ~642–666, and the per-coin branch stays as-is apart from the Score plumbing already delivered in Task 2)
- Test: `tests/news_tool.rs` (extend `a_macro_news_read_carries_no_coin_count` and add one case)

**Interfaces:**
- Consumes: `Judge::score` + `direction_ev` (indirectly, via `judge_news` for per-coin and directly for macro) from Tasks 1–2.
- Produces: no new public API. Behavioural contract, pinned by test: `"sentiment"` is always a signed value in [-1.0, 1.0] and `"source"` is one of `"jev"` / `"keyword"`, on both the macro and the per-coin branch.

- [ ] **Step 1: Write the failing tests in `tests/news_tool.rs`**

  ```rust
  #[tokio::test]
  async fn a_macro_read_uses_the_signed_scale() {
      // ScriptedJudge scripted with score probabilities favouring "bullish"
      // (the scripted `score` field this task adds):
      // sentiment must be positive and within [-1, 1], and source "jev".
      // assert!((value > 0.0) && (value <= 1.0));
      // assert_eq!(source, "jev");
  }

  #[tokio::test]
  async fn a_macro_read_falls_back_to_the_signed_keyword_scale() {
      // Judge whose score errors; headlines "Bitcoin rallies to a new ath".
      // sentiment > 0.0 and source == "keyword" — never a 0..1 probability.
  }

  #[tokio::test]
  async fn an_empty_feed_produces_a_neutral_keyword_read() {
      // No items: the judge must NOT be called; sentiment == 0.0, source == "keyword".
  }
  ```

  Fill the scripted-probability details against the `ScriptedJudge` you update in this task (give it a `score: Result<ScoreOutcome, String>` field next to its `outcome` field, reusing the existing struct shape).

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --test news_tool a_macro -- --nocapture`
  Expected: FAIL — macro branch still returns the Noul probability and calls the judge on an empty feed.

- [ ] **Step 3: Implement the macro branch**

  Replace the macro `noul("Is the overall sentiment of these crypto headlines bullish?")` with `score(&text, "What direction does this news point for the crypto market overall?", &crate::agent::questions::NEWS_DIRECTION_LEVELS)`; on success `sentiment = direction_ev(&outcome.probabilities)` and `source = "jev"` (note: this makes the macro reading direction-only — the abstain band is `|ev| < 0.25`, identical policy to per-coin). On error, or when `items` is empty (guard before building `text`), fall back to `score_headlines(&text)` with `source = "keyword"`; for an empty feed skip the judge entirely and return `sentiment: 0.0`. Add a `/// Macro is a sector-wide read, not coin evidence: sign is consistent by construction, magnitude is the market's, never a coin's.` comment above the branch. The per-coin branch needs no edits beyond Task 2 (it already routes through `judge_news`).

- [ ] **Step 4: Run to verify they pass, and the rest of the news tests stay green**

  Run: `cargo test --jobs 2 --test news_tool`
  Expected: PASS, including the mention-count and failed-judge tests from the file's current suite (the failed-judge test asserts the mention histogram survives a judge failure — keep it passing by not touching the per-coin path).

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/tools.rs tests/news_tool.rs
  git commit -m "fix(agent): one signed scale for every news sentiment reading"
  ```

---

### Task 4: The lesson gate — advisory by default, fail-closed under `refuse`

**Files:**
- Modify: `src/agent/questions.rs` (add `LESSON_VETO_THRESHOLD`, `fn lesson_veto_asks() -> Vec<NoulAsk>` wrapping `contract_asks()`)
- Modify: `src/config.rs` (add `agent_lesson_gate: LessonGate`, parsed `parse_or("AGENT_LESSON_GATE", LessonGate::Flag)?`, plus `impl FromStr for LessonGate` with `flag` / `refuse` / `off`, error message naming the three values; unit test mirroring the `DEEP_TEMPERATURE_RANGE` tests)
- Modify: `src/agent/tools.rs` (new `pub enum LessonGate { Off, Flag, Refuse }` re-exported from config? No — define once in `config.rs`, `use crate::config::LessonGate` in tools.rs; add `lesson_gate: LessonGate` to `ToolCtx`; wire the `LessonWrite` arm)
- Modify: `src/agent/runtime.rs` (the 3 `ToolCtx {` sites: real wiring from `cfg.agent_lesson_gate`)
- Modify: every other `ToolCtx {` site found by the compiler — 25 sites today: `src/agent/loop.rs` ×5, `src/agent/runtime.rs` ×3, `src/agent/tools.rs` ×3, and the tests (`tests/brain.rs` ×7, `tests/brain_unknown_action.rs`, `tests/channels.rs`, `tests/deep_model_compare_live.rs`, `tests/deep_provider_live.rs`, `tests/news_tool.rs`, `tests/tools.rs`, `tests/workers.rs`) — tests set `lesson_gate: LessonGate::Off` unless they are this task's
- Test: new `tests/lesson_gate.rs`

**Interfaces:**
- Consumes: `CONTRACT_RULES`, `NoulAsk`, `Judge::nouls` (existing).
- Produces:
  - `pub enum LessonGate { Off, Flag, Refuse }` in `config.rs` (`Copy, Clone, PartialEq, Eq, Debug`; `FromStr`; default `Flag`). The *refusal* threshold constant `pub const LESSON_VETO_THRESHOLD: f64 = 0.94;` lives in `questions.rs` beside `CONTRACT_YES`.
  - `ToolCtx` gains `pub lesson_gate: LessonGate`.
  - `lesson_write` under `flag` journals one row of kind `lesson_flag` whose text is `p_flows=<f> p_funding=<f> p_stop=<f> outcome=<ok|flag|error>` (no lesson body in this row; the lesson itself is the row it flags). Under `refuse`, a write with `p_flows >= LESSON_VETO_THRESHOLD` is refused with `ToolErrorCode::BadArgs` and a message naming the rule: `lesson refused: the text reads as making news an outright veto (p=0.97)`. Judge error under `refuse` refuses with `lesson refused: judgment unavailable: <err>`.

- [ ] **Step 1: Write the failing tests in `tests/lesson_gate.rs`**

  ```rust
  #[tokio::test]
  async fn flag_mode_accepts_and_journals() {
      // FakeJudge noul_p = 0.9; lesson_gate: Flag.
      // call(LessonWrite, {text: "watch the flow"}, &ctx).await is Ok
      // and the journal carries a lesson_flag row with outcome=flag and the p values.
  }

  #[tokio::test]
  async fn flag_mode_survives_a_dead_judge() {
      // FakeJudge err = true; lesson_gate: Flag.
      // Ok(_), and the lesson_flag row says outcome=error. The lesson row exists.
  }

  #[tokio::test]
  async fn refuse_mode_refuses_only_the_news_veto() {
      // FakeJudge scripted per-ask: flows=0.97, funding=0.99, stop=0.99.
      // refuse → Err naming the news-veto rule; funding and stop alone NEVER refuse.
  }

  #[tokio::test]
  async fn refuse_mode_is_fail_closed() {
      // FakeJudge err = true; lesson_gate: Refuse.
      // Err with "judgment unavailable". No lesson row, no lesson_flag row.
  }

  #[tokio::test]
  async fn off_mode_does_not_call_the_judge() {
      // lesson_gate: Off and a judge that panics on any call (a counting panic!( )
      // or FakeJudge err flag combined with a marker) — the write succeeds and no
      // lesson_flag row appears.
  }
  ```

  Use the `FakeJudge` shape from `perception.rs` (it already supports a single `noul_by_marker` override; extend it with `noul_rules: Option<Vec<(String, f64)>>` — substring → p, matched against the instructions of each ask, first match wins, consulted after `noul_by_marker`, before `noul_p` — so one batch can answer the three contract asks differently). The marker strings exist: the three asks' instructions are distinct (`"Does the text make a news reading an outright veto"`, `"Does the text treat the funding rate"`, `"Does the text allow an entry without a stop"`).

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --test lesson_gate -- --nocapture`
  Expected: FAIL — `lesson_gate` field and enum do not exist.

- [ ] **Step 3: Implement the config enum, the question asks, the ToolCtx field and the arm**

  `questions.rs`: `lesson_veto_asks()` returns the three `CONTRACT_RULES` as `NoulAsk`s with their criteria (reuse `contract_asks()` verbatim — do not fork the wording); `LESSON_VETO_THRESHOLD = 0.94` with a doc comment: the operating point the 2026-11-12 sweep chose for `noul_breach` on the local Laya judge; re-tune with `src/bin/eval_judgments.rs`, never by hand here.
  `config.rs`: `LessonGate` next to the other string-enum configs, `parse_or` wiring, and a test that `AGENT_LESSON_GATE=banana` fails with a message naming `flag, refuse, off`.
  `tools.rs` `LessonWrite` arm (and only that arm — `JournalWrite` is untouched): after `let text = str_arg(&args, "text")?;`, branch on `ctx.lesson_gate`:
  - `Off` → existing behaviour.
  - `Flag` → `ctx.judge` present: `.nouls(&text, &lesson_veto_asks()).await`, journal `lesson_flag` with the three p values and `outcome=ok|flag` (`flag` iff `flows >= 0.7` — the review line, not the refusal line); judge error journals `outcome=error`; always then write the lesson. Judge absent → write, no row (same silence as today).
  - `Refuse` → judge present: error → refuse (`BadArgs`, `lesson refused: judgment unavailable: …`); `p_flows >= LESSON_VETO_THRESHOLD` → refuse naming the rule; else journal `lesson_flag` with `outcome=ok` and write. Judge absent → **refuse** with `lesson refused: no judge configured` (refusing is the configured mode; silent allow would make `refuse` meaningless).
  Journaling uses the existing `ctx.memory.append_journal("lesson_flag", coin, &row, "", None)` — redaction is internal.

- [ ] **Step 4: Update every `ToolCtx {` site**

  Run: `grep -rn "ToolCtx {" --include=*.rs src tests` — add `lesson_gate:` at each: `Off` in every test constructor, `cfg.agent_lesson_gate` in `runtime.rs`. The compiler enforces exhaustiveness; treat any missed site as a build failure.

- [ ] **Step 5: Run the whole suite**

  Run: `cargo test --jobs 2`
  Expected: PASS, including the new `lesson_gate` tests and all pre-existing tool/brain/channels tests.

- [ ] **Step 6: Commit**

  ```bash
  git add -A
  git commit -m "feat(agent): lesson writes pass the contract judgment, flagged by default"
  ```

---

### Task 5: The unassigned-headline supplement — bounded judge recall for named-coin news

**Files:**
- Modify: `src/market/rss_news.rs` (new `pub fn unassigned_headlines(items: &[Headline], coin: &str, cap: usize) -> Vec<Headline>` beside `candidate_headlines`; new unit tests)
- Modify: `src/agent/questions.rs` (new `pub fn relevance_asks(topic: &str, headlines: &[Headline]) -> Vec<NoulAsk>` and `pub async fn relevant_headlines(judge: &dyn Judge, topic: &str, headlines: &[Headline]) -> Result<Vec<usize>, String>`)
- Modify: `src/agent/tools.rs` (per-coin News branch, after `let candidates = candidate_headlines(&items, &topic);`, ~line 686)
- Test: `tests/news_tool.rs` (two cases) + `src/market/rss_news.rs` unit tests

**Interfaces:**
- Consumes: `candidate_headlines`, `Headline`, `Judge::nouls`, existing per-coin `judge_news` call.
- Produces:
  - `unassigned_headlines(items, coin, cap)` — the `cap` most recent items whose titles match no alias for `coin` (index order preserved), capped so one call costs one batched judge request (25).
  - `relevance_asks(topic, headlines)` — one Noul per headline quoted inline: instructions `format!("Does this headline concern {topic}? The headline is: \"{title}\"")`, names `headline_1..n`, state `headlines.join("\n")` with the same numbering visible in the text (number each line `{i}. {title}`). Criteria: yes = `headline is about {topic} specifically, not merely its sector`, no = `headline names the sector or another coin, or is unrelated`.
  - `relevant_headlines(judge, topic, headlines) -> Result<Vec<usize>, String>` — indices whose p ≥ 0.7; a missing answer is an error (same convention as `engine_rule_sentences`).
- Behaviour contract: the supplement runs **only** when `candidates.is_empty()` and a judge is configured; hits are appended to `candidates` (so the judge ranks them and the brain sees them in `items`); **`mentions` is untouched** — the histogram stays alias-counted and the flow vote keeps its code-owned floor; a supplement error leaves `candidates` empty and the read exactly as today (source `keyword`, sentiment 0.0, items `[]`).

- [ ] **Step 1: Write the failing unit tests in `rss_news.rs` and `tests/news_tool.rs`**

  ```rust
  // rss_news.rs
  #[test]
  fn unassigned_headlines_returns_the_newest_misses_capped() {
      // 30 items, 2 alias-matching "Bitcoin" and 28 others, cap 25 →
      // the 25 most recent non-Bitcoin items, order preserved.
  }

  // tests/news_tool.rs
  #[tokio::test]
  async fn the_supplement_finds_an_unlisted_name() {
      // FakeNews items: ["Sui launches mainnet staking"]; ScriptedJudge with its
      // noul_p set to 0.9 (this task extends ScriptedJudge with a `noul_p: f64`
      // field, updating its existing constructors to `noul_p: 0.1` so today's
      // assertions are unchanged) and its score path returning the
      // bullish-leaning probabilities. The reading's items include the Sui
      // headline, source == "jev".
  }

  #[tokio::test]
  async fn the_supplement_does_not_move_the_mention_floor() {
      // Same shape, but assert reading["SUIUSDT"]["mentions"] sums to 0 and the
      // reported "mentions" field is 0: the judge found the headline, the code
      // count did not move.
  }

  #[tokio::test]
  async fn no_candidates_no_calls() {
      // Empty items: FakeJudge with a panic-on-call marker; the tool returns
      // items: [], source "keyword", and the judge was never invoked.
  }
  ```

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --test news_tool the_supplement -- --nocapture`
  Expected: FAIL — `unassigned_headlines` does not exist.

- [ ] **Step 3: Implement `unassigned_headlines`**

  `items.iter().filter(|i| !names_coin(&i.title, coin)).rev().take(cap)` reversed back to chronological order — a stable, oldest-first Vec. Do not touch `candidate_headlines` or the histogram.

- [ ] **Step 4: Implement `relevance_asks` / `relevant_headlines`**

  `let state = headlines.iter().enumerate().map(|(i, h)| format!("{}. {}", i + 1, h.title)).collect::<Vec<_>>().join("\n");` asks name `headline_{i+1}`; `relevant_headlines` maps back indices with `p >= 0.7`; any missing answer → `Err`.

- [ ] **Step 5: Wire the per-coin branch in `tools.rs`**

  ```rust
  let candidates = crate::market::rss_news::candidate_headlines(&items, &topic);
  let candidates = if candidates.is_empty() {
      match ctx.judge {
          Some(judge) => {
              let misses = crate::market::rss_news::unassigned_headlines(&items, &topic, 25);
              match crate::agent::questions::relevant_headlines(judge, &topic, &misses).await {
                  Ok(indices) => indices.into_iter().filter_map(|i| misses.get(i).cloned()).collect(),
                  Err(_) => Vec::new(),
              }
          }
          None => Vec::new(),
      }
  } else {
      candidates
  };
  ```
  (`Headline` is `Clone` — check the derive on the struct in `rss_news.rs`; it is, today.)

- [ ] **Step 6: Run the suite**

  Run: `cargo test --jobs 2 --test news_tool && cargo test --jobs 2 --lib market::rss_news`
  Expected: PASS.

- [ ] **Step 7: Commit**

  ```bash
  git add src/market/rss_news.rs src/agent/questions.rs src/agent/tools.rs tests/news_tool.rs
  git commit -m "feat(agent): judge the headlines the alias table cannot name"
  ```

---

### Task 6: Calibration hook and the record

**Files:**
- Create: `docs/ANALYSIS-2026-11-18-news-judgments.md`
- Modify: `docs/ANALYSIS-2026-11-12-typesafe-judgment.md` (status note only)
- No code changes unless the sweep forces a threshold edit, which must land as its own commit.

**Interfaces:** none. This task produces the measured evidence the operator needs to flip `AGENT_LESSON_GATE` from `flag` to `refuse`.

- [ ] **Step 1 [live, needs operator go-ahead]: re-run the contract sweep for `flows_as_veto`**

  Run: `cargo run --jobs 2 --bin eval_judgments -- --rules flows_as_veto` (check the bin's `--help` for the exact flag; it reads `docs/eval/judgments.json` and talks only to `LAYA_BASE_URL`). Record: tune AUC, holdout AUC, the chosen τ, and whether it differs from 0.94. If the binary lacks the flag, run it bare and transcribe the flows row.

- [ ] **Step 2: Write `docs/ANALYSIS-2026-11-18-news-judgments.md`**

  One page: what changed (Task 1–5 in one line each), the macro-scale fix, the Score EV policy, the lesson gate's three modes with the refuse threshold's provenance (the 0.94 operating point, or its replacement from Step 1), the supplement's bounded cost (zero extra calls when aliases hit; one 25-question batched call otherwise), and the explicit follow-ups this plan did **not** do: re-opening the removed-guard gate on a calibrated judge (still blocked on the 2026-11-12 sweep), counting judge-relevant mentions toward `NEWS_MIN_MENTIONS` (a separate measured change), and cross-coin direction batching (rejected here: the call structure is per-coin, and batching would move the state across coins with no proven drift-free win).

- [ ] **Step 3: Patch the 2026-11-12 analysis's status lines**

  Mark §5/§6 and the macro-scale finding as landed on 2026-11-18; leave §1 (removed guard) marked blocked.

- [ ] **Step 4: Commit**

  ```bash
  git add docs/ANALYSIS-2026-11-18-news-judgments.md docs/ANALYSIS-2026-11-12-typesafe-judgment.md
  git commit -m "docs: record the news judgment calibration status"
  ```

---

## Done when

- `cargo test --jobs 2` is green; `cargo clippy --jobs 2` is clean on the touched files.
- `"sentiment"` is signed in [-1, 1] from every news path, and the macro branch never returns a raw probability.
- `AGENT_LESSON_GATE` defaults to `flag`; the live book runs with it flagged or off, never refusing on a judgment, until the operator flips it after the Task 6 sweep.
- GLOSSARY terms respected at every seam: judgments are signals; only code refuses.
