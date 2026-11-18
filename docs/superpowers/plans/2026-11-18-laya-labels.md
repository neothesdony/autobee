# A closed, described label table for judge questions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make every label AutoBees sends to the Laya judge a described, code-owned option, close the perception label set so an unrecognised label is no judgement, stop the news questions from using the checkpoint's known polarity failure shape, and give the last criteria-less noul — the worker memo's confidence — a named pair of sides.

**Architecture:** One new module, `src/agent/labels.rs`, owns the vocabulary: the two perception labels as an enum, described `choice` options, the news option cap, and the true/false meanings of both direction nouls. `Judge::choice` starts taking described options instead of bare strings, so a bare label cannot be sent at all; `perceive_with` parses the answer back through the enum and returns `None` for anything it did not offer; `judge_news` ranks by positional index labels (`h1..hn`) with the headline as the description, deduplicated and capped at the option-token budget; the two direction nouls and the worker confidence read go through the existing batched `nouls` with named sides. Eval imports the same table, so a tuned threshold means something.

**Tech Stack:** Rust 2024 / rustc 1.85, `typesafe-sdk = "0.3"`, existing `Judge`/`HttpJudge` in `src/agent/perception.rs`, the local Laya server as the only judge backend.

**Spec:** `docs/ANALYSIS-2026-11-18-laya-labels.md` (findings 1–7 and the 2026-11-18 addendum), with ADR 0007 as the binding measurement (the resident checkpoint's vocabulary does not contain the gate's labels) and the checkpoint's own label rules as binding: descriptions distinguish options; a criteria-less `noul` answers `no` whatever the state on the English checkpoint; `choice` keys must not be boolean words; option text shares `head_max_len`; option order moves the answer on every published checkpoint.

## Global Constraints

- 50% CPU/RAM cap: every cargo command below uses `--jobs 2`. No unbounded test parallelism.
- Rust edition 2024, `rust-version = "1.85"`; `[lints.clippy] pedantic = "warn"` — keep `cargo clippy --jobs 2 --all-targets` clean; no new `unsafe`.
- No new dependencies. `typesafe-sdk 0.3.0` already provides `Question::choice(instructions, criteria)`, `Question::noul`, `NoulCriteria`, `JsonContent`, and `impl Serialize for Question`.
- **Jev = Laya.** Every judge call in this plan goes through the existing `HttpJudge` against the local Laya server (`LAYA_BASE_URL`, `LAYA_MODEL`). `api.typesafe.ai` is not used anywhere in this plan.
- A judge error is never an answer. Every changed path keeps its existing failure behaviour: a failed reading is `None` (no judgement), never a value.
- **The question changes.** The perception options gain descriptions and the direction nouls gain labels, so those are new questions. `AGENT_PERCEPTION_GATE` stays `0.7`; no task lowers a threshold or hand-tunes one. Every measurement recorded before this change is on the old encoding and is not comparable after it; re-running `eval_judgments` is a **[live]** step requiring the operator's go-ahead.
- **Freeze the table at the end of Task 8.** The label text is what a training set encodes. Once the engine starts archiving states for a checkpoint, no task — and no later change — may edit `PERCEPTION_OPTIONS`, the news labels, or a direction criterion until that collection window closes, or the dataset blends two encodings and measures the mixture.
- **`docs/eval/perception.json` is pre-change.** Its 16 states answer the old question. Grade the new encoding on states archived after Task 8; do not tune a threshold on that file.
- Any step that contacts the Laya server is marked **[live]**. The text sent is stored public/project text, never live account state, and never `api.typesafe.ai`.
- Every persisted or journalled string goes through `crate::redact::redact` (`append_journal` does it internally; never bypass it). The archived `label` field keeps its existing string spelling (`opportunity`, `no_edge`).
- Glossary terms as in `GLOSSARY.md`: a judgment is a **signal**, never a veto; only the perception gate's confirmed `no_edge` prevents the Queen from being asked.
- Conventional commit subjects as in `git log`: `feat(agent): …`, `fix(agent): …`, `test(agent): …`, `docs: …`.
- Out of scope, deliberately: mapping the beebots strategy menu (ADAPT/KEEP/HOLD/…) onto engine terms. That is the owner's checkpoint decision in ADR 0007, and it changes what the gate means.

## Review Focus

1. **A label the engine never offered.** A server or fine-tune answer of `KEEP`, `No_Edge`, or `no edge` must be no judgement (the deep loop runs), never a quiet "opportunity". → Task 3, `an_unrecognised_label_is_no_judgment`.
2. **Two feeds carrying the same headline.** One option, one probability, and the relevant list carries the title once — not twice. → Task 4, `two_identical_titles_share_one_option_and_one_probability`.
3. **A coin with more candidates than the cap.** The judge must see at most `NEWS_MAX_OPTIONS` described options, keeping the newest — the cap is a token-budget figure, not a relevance one: eight options keep ~22 tokens each at `head_max_len = 192`, twelve keep ~14, and a trimmed headline can read the same as its neighbour. → Task 4, `the_ranking_sends_at_most_the_option_cap`.
4. **An empty candidate set.** Zero questions, zero calls, `None` — the judge is not asked about nothing. → Task 4, `an_empty_candidate_set_asks_nothing`.
5. **The direction judge fails or is unsure.** `judge_news` returns `None` so the caller falls back to the deterministic reading; the macro branch falls back to `score_headlines`; neither becomes a neutral sentiment that looks like a reading. → Task 5 (existing failure test plus the macro fallback test in `tests/news_tool.rs`).
6. **The confirm read still inverts the options.** The second encoding must reverse label *and* description together, or the probe measures a different question. → Task 2, updated `the_option_order_reaches_the_judge`.
7. **The worker memo's confidence.** A criteria-less `noul` answers `no` whatever the state on the English checkpoint, and that number is rendered into the Queen's prompt as `(confidence …)`. → Task 8, `the_worker_confidence_question_names_both_sides`.

---

### Task 1: The label table

**Files:**
- Create: `src/agent/labels.rs`
- Modify: `src/agent/mod.rs` (add `pub mod labels;` in alphabetical position, between `guard` and `levels`)
- Test: `src/agent/labels.rs` (`mod tests` in the same file)

**Interfaces:**
- Consumes: nothing (pure module).
- Produces:
  ```rust
  /// The two labels the perception gate offers, and the answer must be one of them.
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum PerceptionLabel { Opportunity, NoEdge }

  impl PerceptionLabel {
      #[must_use] pub const fn as_str(self) -> &'static str;   // "opportunity" | "no_edge"
      #[must_use] pub fn from_choice_label(label: &str) -> Option<Self>; // exact match, else None
  }
  impl std::fmt::Display for PerceptionLabel;

  /// One option of a `choice` question: the string the model returns and the
  /// text it reads. The description is required because a bare label gives the
  /// model nothing to distinguish the options.
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub struct ChoiceOption<'a> { pub label: &'a str, pub description: &'a str }

  pub const PERCEPTION_INSTRUCTIONS: &str = "Is there a tradable opportunity right now, or is there no edge?";
  pub const PERCEPTION_OPTIONS: [ChoiceOption<'static>; 2];  // opportunity, no_edge in that order
  /// Option text shares `head_max_len` (192 on the English checkpoint): the
  /// allowance per option is `max(4, (192 - 16) / k)`, so 8 options keep about
  /// 22 tokens each and 12 keep about 14. Headlines are longer than 14 tokens,
  /// and a trimmed option can read the same as its neighbour.
  pub const NEWS_MAX_OPTIONS: usize = 8;

  /// The `(yes, no)` meanings for the news-direction noul, naming both sides.
  #[must_use] pub fn direction_criteria(coin: &str) -> (String, String);
  /// The `(yes, no)` meanings for the macro-feed noul, naming both sides.
  #[must_use] pub const fn macro_direction_criteria() -> (&'static str, &'static str);
  ```

- [ ] **Step 1: Write the failing tests**

  Create `src/agent/labels.rs` holding only `mod tests`, declare `pub mod labels;` in
  `src/agent/mod.rs`, and write:

  ```rust
  #[test]
  fn every_perception_option_parses_back_to_its_label() {
      assert_eq!(
          PerceptionLabel::from_choice_label(PERCEPTION_OPTIONS[0].label),
          Some(PerceptionLabel::Opportunity)
      );
      assert_eq!(
          PerceptionLabel::from_choice_label(PERCEPTION_OPTIONS[1].label),
          Some(PerceptionLabel::NoEdge)
      );
  }

  #[test]
  fn a_label_is_read_only_in_its_canonical_spelling() {
      assert_eq!(PerceptionLabel::NoEdge.as_str(), "no_edge");
      assert_eq!(PerceptionLabel::from_choice_label("no_edge"), Some(PerceptionLabel::NoEdge));
      assert_eq!(PerceptionLabel::from_choice_label("No_Edge"), None);
      assert_eq!(PerceptionLabel::from_choice_label("no edge"), None);
      assert_eq!(PerceptionLabel::from_choice_label("KEEP"), None);
  }

  #[test]
  fn every_perception_option_is_described() {
      for option in PERCEPTION_OPTIONS {
          assert!(!option.description.trim().is_empty(), "{} is bare", option.label);
      }
      assert_ne!(PERCEPTION_OPTIONS[0].description, PERCEPTION_OPTIONS[1].description);
  }

  #[test]
  fn both_direction_questions_name_both_sides() {
      let (yes, no) = direction_criteria("BTCUSDT");
      assert!(yes.contains("bullish") && yes.contains("BTCUSDT"));
      assert!(no.contains("bearish") && no.contains("BTCUSDT"));

      let (yes, no) = macro_direction_criteria();
      assert!(yes.contains("bullish"));
      assert!(no.contains("bearish"));
  }
  ```

- [ ] **Step 2: Run to verify it fails**

  Run: `cargo test --jobs 2 --lib agent::labels`
  Expected: FAIL to compile — `PerceptionLabel`, `PERCEPTION_OPTIONS` and the rest are not defined yet.

- [ ] **Step 3: Implement the module**

  Write `src/agent/labels.rs` with the items in **Interfaces**. Module doc: "The label vocabulary every judge question uses. A label is code-owned: the model returns it verbatim, the description is what the model reads, and a label this module does not know is no judgement." Descriptions to use verbatim:

  - `opportunity`: `"a tradable edge the sensed channels agree on, worth opening new risk now"`
  - `no_edge`: `"no such edge: the channels disagree, or are too weak to trade"`

  `direction_criteria(coin)` returns `(format!("the headlines are bullish for {coin}"), format!("the headlines are bearish for {coin}, or they give no direction"))`. `macro_direction_criteria()` returns `("the headlines read bullish for crypto overall", "the headlines read bearish or directionless for crypto overall")`. Document the tuple order as `(yes, no)` on both.

- [ ] **Step 4: Run to verify it passes**

  Run: `cargo test --jobs 2 --lib agent::labels`
  Expected: PASS, 4 tests.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/labels.rs src/agent/mod.rs
  git commit -m "feat(agent): add the judge label table"
  ```

---

### Task 2: A choice option carries its description

**Files:**
- Modify: `src/agent/perception.rs` (the `Judge` trait ~line 57; `HttpJudge::choice` ~line 404; `FakeJudge::choice` ~line 545; `LabelJudge::choice` ~line 742; `perceive_with` ~line 264; `judge_news` ~line 182; the module's test module)
- Modify: `tests/gate.rs` (`SeqJudge::choice` ~line 125)
- Modify: `tests/news_tool.rs` (`ScriptedJudge::choice` ~line 46)
- Test: `src/agent/perception.rs` test module

**Interfaces:**
- Consumes: `crate::agent::labels::{ChoiceOption, PERCEPTION_OPTIONS}` (Task 1).
- Produces:
  ```rust
  async fn choice(&self, state: &str, instructions: &str, options: &[ChoiceOption<'_>]) -> Result<ChoiceOutcome, String>;
  ```
  on `Judge` (breaking change; every impl updates), and
  ```rust
  fn choice_criteria(options: &[ChoiceOption<'_>]) -> Vec<(String, Option<typesafe_sdk::JsonContent>)>;
  ```
  private to `perception.rs`, mapping every option to `Some(JsonContent)`.
  `perceive_with(judge, snapshot, gate, options: [ChoiceOption<'static>; 2])` replaces the `[&str; 2]` parameter; `perceive` passes `PERCEPTION_OPTIONS`.

- [ ] **Step 1: Write the failing wire test in `perception.rs`'s test module**

  ```rust
  #[test]
  fn a_choice_option_reaches_the_wire_with_its_description() {
      let question = typesafe_sdk::Question::choice("q", choice_criteria(&PERCEPTION_OPTIONS));
      let wire = serde_json::to_value(&question).unwrap();
      assert_eq!(wire["criteria"]["opportunity"], PERCEPTION_OPTIONS[0].description);
      assert_eq!(wire["criteria"]["no_edge"], PERCEPTION_OPTIONS[1].description);
      assert!(
          wire["criteria"].as_object().unwrap().values().all(serde_json::Value::is_string),
          "no option may be sent bare: {wire}"
      );
  }
  ```

- [ ] **Step 2: Run to verify it fails**

  Run: `cargo test --jobs 2 --lib agent::perception::tests::a_choice_option`
  Expected: FAIL — `choice_criteria` does not exist (and `PERCEPTION_OPTIONS` is not imported yet).

- [ ] **Step 3: Implement the signature change**

  In `perception.rs`: import `ChoiceOption` and `PERCEPTION_OPTIONS`; add `choice_criteria`; change the trait, `HttpJudge` (`Question::choice(instructions, choice_criteria(options))`), `FakeJudge` (ignore options, keep the scripted answer), `LabelJudge` (record `options.iter().map(|o| o.label.to_string())`), `perceive_with` (call `judge.choice(snapshot, instructions, &options)`; keep the two-option order under the caller's control), and `judge_news` (interim: build `Vec<ChoiceOption>` with the title as both label and description — Task 4 replaces this). In `tests/gate.rs` and `tests/news_tool.rs`, change the parameter type and record `option.label`; no assertion about descriptions is added there.

- [ ] **Step 4: Run to verify it passes**

  Run: `cargo test --jobs 2 --lib agent::perception` then `cargo test --jobs 2 --test gate --test news_tool`
  Expected: PASS. `the_option_order_reaches_the_judge` still sees `["no_edge", "opportunity"]` on the confirm read.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/perception.rs tests/gate.rs tests/news_tool.rs
  git commit -m "feat(agent): require a description on every choice option"
  ```

---

### Task 3: The perception reading has a closed label set

**Files:**
- Modify: `src/agent/perception.rs` (`Perception` ~line 82, `vetoes` ~line 104, `perceive_with` ~line 264)
- Modify: `src/agent/loop.rs` (the perception journal format ~line 917, `perception_record` ~line 2239)
- Test: `src/agent/perception.rs` test module; `tests/gate.rs` archive assertion ~line 387

**Interfaces:**
- Consumes: `PerceptionLabel`, `PERCEPTION_INSTRUCTIONS` (Task 1).
- Produces: `pub label: PerceptionLabel` on `Perception` (replacing `String`); `Perception` no longer derives `Default` (nothing constructs it with `..Default::default()`); `vetoes(gate)` matches `PerceptionLabel::NoEdge`; `perceive_with` returns `None` when `choice.label` does not parse.

- [ ] **Step 1: Write the failing tests**

  ```rust
  #[tokio::test]
  async fn an_unrecognised_label_is_no_judgment() {
      let judge = FakeJudge {
          choice: Some(choice("KEEP", 0.99, &[("KEEP", 0.99), ("opportunity", 0.01)])),
          ..Default::default()
      };
      assert!(
          perceive(&judge, "equity=100", 0.7).await.is_none(),
          "a label the question never offered is not a reading"
      );
  }

  #[tokio::test]
  async fn the_reading_carries_the_label_type_not_a_wire_string() {
      let judge = FakeJudge {
          choice: Some(choice("no_edge", 0.9, &[("opportunity", 0.1), ("no_edge", 0.9)])),
          ..Default::default()
      };
      let perception = perceive(&judge, "equity=100", 0.7).await.unwrap();
      assert_eq!(perception.label, PerceptionLabel::NoEdge);
  }
  ```

- [ ] **Step 2: Run to verify it fails**

  Run: `cargo test --jobs 2 --lib agent::perception::tests::an_unrecognised_label`
  Expected: FAIL — today the `KEEP` reading is `Some` with `flags = ["opportunity"]`.

- [ ] **Step 3: Implement the closed set**

  Parse with `PerceptionLabel::from_choice_label(&choice.label)`; on `None`, log at `tracing::debug!` under `BRAIN_LOG_TARGET` ("perception label not in the question's option set; no judgment") and return `None`. Index the probability maps by `label.as_str()`. Use `PERCEPTION_INSTRUCTIONS` for the instruction text. In `loop.rs`, the journal format keeps `perception.label` (Display renders the canonical string) and `perception_record` uses `perception.label.as_str()`; the archived string stays `opportunity`/`no_edge`. Update the existing `a_confident_no_edge_vetoes` assertion to `PerceptionLabel::NoEdge`; the compiler finds any other `label` comparison.

- [ ] **Step 4: Run to verify it passes**

  Run: `cargo test --jobs 2 --lib agent::perception` then `cargo test --jobs 2 --test gate`
  Expected: PASS, including `record["label"] == "no_edge"` in `tests/gate.rs`.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/perception.rs src/agent/loop.rs tests/gate.rs
  git commit -m "feat(agent): treat an unrecognised perception label as no judgment"
  ```

---

### Task 4: The news ranking labels are positions, not titles

**Files:**
- Modify: `src/agent/perception.rs` (`judge_news` ~line 167 and its tests)
- Test: `src/agent/perception.rs` test module

**Interfaces:**
- Consumes: `NEWS_MAX_OPTIONS` (Task 1), `ChoiceOption` and the new `Judge::choice` (Task 2).
- Produces: no public signature change. `judge_news` sends at most `NEWS_MAX_OPTIONS` options labelled `h1..hn`, descriptions are the deduplicated titles in feed order (newest first), and `NewsJudgement.relevant` still holds titles.

- [ ] **Step 1: Write the failing tests**

  ```rust
  #[derive(Default)]
  struct OptionJudge {
      seen: Mutex<Vec<Vec<(String, String)>>>, // (label, description) per call
      probability: f64,                        // P("h1") in the ranking answer
  }

  impl OptionJudge {
      fn last(&self) -> Vec<(String, String)> {
          self.seen.lock().unwrap().last().cloned().unwrap_or_default()
      }
  }

  // `impl Judge for OptionJudge`: `choice` records
  // `options.iter().map(|o| (o.label.to_string(), o.description.to_string()))`
  // and returns `choice("h1", self.probability, &[("h1", self.probability)])`;
  // `noul` and `nouls` return 0.9, so the direction reads bullish.

  #[tokio::test]
  async fn two_identical_titles_share_one_option_and_one_probability() {
      let judge = OptionJudge { probability: 0.9, ..Default::default() };
      let candidates = vec![headline("Bitcoin surges past ATH"), headline("Bitcoin surges past ATH")];
      let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();
      let options = judge.last();
      assert_eq!(options.len(), 1);
      assert_eq!(options[0], ("h1".to_string(), "Bitcoin surges past ATH".to_string()));
      assert_eq!(judgement.relevant, vec!["Bitcoin surges past ATH".to_string()]);
  }

  #[tokio::test]
  async fn the_ranking_sends_at_most_the_option_cap() {
      let judge = OptionJudge::default();
      let candidates: Vec<_> = (0..20).map(|i| headline(&format!("Bitcoin headline {i}"))).collect();
      let _ = judge_news(&judge, "BTCUSDT", &candidates).await;
      let options = judge.last();
      assert_eq!(options.len(), NEWS_MAX_OPTIONS);
      assert_eq!(options[0].0, "h1");
      assert_eq!(options[NEWS_MAX_OPTIONS - 1].0, format!("h{NEWS_MAX_OPTIONS}"));
      assert_eq!(options[0].1, "Bitcoin headline 0", "the newest candidates are kept");
  }

  #[tokio::test]
  async fn an_empty_candidate_set_asks_nothing() {
      let judge = OptionJudge::default();
      assert!(judge_news(&judge, "BTCUSDT", &[]).await.is_none());
      assert!(judge.last().is_empty(), "the judge is not asked about nothing");
  }
  ```

  Update the three existing `judge_news` tests to key their `probabilities` maps by `h1`/`h2` instead of by title. Add to the test module, since the existing tests spell the struct inline:

  ```rust
  fn headline(title: &str) -> crate::market::rss_news::Headline {
      crate::market::rss_news::Headline { title: title.into(), ts: 0 }
  }
  ```

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --lib agent::perception::tests::two_identical_titles`
  Expected: FAIL — options are labelled with the titles and both copies survive.

- [ ] **Step 3: Implement the index labels**

  Deduplicate titles preserving feed order, `take(NEWS_MAX_OPTIONS)`; build `labels: Vec<String>` as `h1..hn`; zip into `Vec<ChoiceOption>`; send `titles.join("\n")` as the state. Build `relevant` by iterating `titles` with `labels[i]` and the `NEWS_RELEVANCE_THRESHOLD`, not by looking up the title. Keep the empty early return and the direction call as they are (Task 5 rewrites the direction). Update the `judge_news` doc to say the label is the position and the description is the headline, and that the cap is a token-budget figure, not a relevance one: at `head_max_len = 192` each option gets `max(4, (192 - 16) / k)` tokens, so 8 keeps ~22 and 12 keeps ~14, where a trimmed headline can read the same as its neighbour.

- [ ] **Step 4: Run to verify they pass**

  Run: `cargo test --jobs 2 --lib agent::perception`
  Expected: PASS.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/perception.rs
  git commit -m "fix(agent): rank news by position, not by headline text"
  ```

---

### Task 5: Both direction questions name their two sides

**Files:**
- Modify: `src/agent/perception.rs` (`judge_news` direction half ~line 220 and its tests)
- Modify: `src/agent/tools.rs` (the macro branch ~line 765)
- Modify: `tests/news_tool.rs` (the macro test ~line 164 and `ScriptedJudge`)
- Test: `src/agent/perception.rs` test module; `tests/news_tool.rs`

**Interfaces:**
- Consumes: `direction_criteria`, `macro_direction_criteria` (Task 1); `Judge::nouls` and `NoulAsk::with_criteria` (existing).
- Produces: no public signature change. `judge_news` asks one named `NoulAsk` (`name = "direction"`) through `nouls`; the macro branch asks one named `"macro"` through `nouls`. Both read `answers.get(name)`; a missing name or a judge error is `None` (news) or the keyword fallback (macro).

- [ ] **Step 1: Write the failing tests**

  In `perception.rs`:

  ```rust
  #[derive(Default)]
  struct AskJudge {
      asks: Mutex<Vec<NoulAsk>>,
      probability: f64, // the direction Noul's answer, and P("h1") in the ranking
  }

  impl AskJudge {
      fn asks(&self) -> Vec<NoulAsk> { self.asks.lock().unwrap().clone() }
  }

  // `impl Judge for AskJudge`: `choice` returns `choice("h1", self.probability,
  // &[("h1", self.probability)])`; `nouls` pushes every ask into `self.asks` and
  // returns `Ok(asks.iter().map(|a| (a.name.clone(), self.probability)).collect())`.

  #[tokio::test]
  async fn the_direction_question_names_both_sides() {
      let judge = AskJudge { probability: 0.9, ..Default::default() };
      let candidates = vec![headline("Bitcoin surges past ATH")];
      let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();
      assert!(judgement.sentiment > 0.0);
      let asks = judge.asks();
      assert_eq!(asks.len(), 1);
      assert_eq!(asks[0].name, "direction");
      let yes = asks[0].yes.as_deref().expect("the true side must be named");
      let no = asks[0].no.as_deref().expect("the false side must be named");
      assert!(yes.contains("bullish") && no.contains("bearish"));
  }
  ```

  In `tests/news_tool.rs`, give `ScriptedJudge` a `nouls` impl that records the asks, and extend `a_macro_news_read_carries_no_coin_count` (or add a sibling) to assert one ask named `macro` with both sides named. The test's news provider must return at least one headline so the macro branch is reached with a non-empty state. Add `a_failed_macro_judgment_falls_back_to_keyword`: give `ScriptedJudge` a `noul_fails: bool`; when set, `nouls` returns `Err`, and the test asserts `source == "keyword"` and a finite `sentiment` (the keyword path, not 0.0 pretending to be a reading).

- [ ] **Step 2: Run to verify it fails**

  Run: `cargo test --jobs 2 --lib agent::perception::tests::the_direction_question`
  Expected: FAIL — `asks()` is empty: the direction is asked through `noul`, which carries no criteria.

- [ ] **Step 3: Implement**

  In `judge_news`, replace the `noul` call with:

  ```rust
  let (yes, no) = crate::agent::labels::direction_criteria(coin);
  let asks = [NoulAsk::noul("direction", format!("Is the news in these headlines bullish for {coin}?"))
      .with_criteria(yes, no)];
  let answers = judge.nouls(&selected, &asks).await.ok()?;
  let bullish = answers.get("direction").copied()?;
  ```

  In `tools.rs`, the macro branch does the same with `macro_direction_criteria()` and name `"macro"`; `Err` keeps the existing `score_headlines` fallback and `source = "keyword"`. Keep the empty-text guard: if the joined feed is empty, skip the judge and use `score_headlines` with `source = "keyword"` (today an empty state still reaches `noul`).

- [ ] **Step 4: Run to verify it passes**

  Run: `cargo test --jobs 2 --lib agent::perception` then `cargo test --jobs 2 --test news_tool`
  Expected: PASS, including `a_judge_failure_yields_no_news_judgement` (a failed `nouls` is `None`).

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/perception.rs src/agent/tools.rs tests/news_tool.rs
  git commit -m "fix(agent): name both sides of the news direction question"
  ```

---

### Task 6: Eval asks the production questions

**Files:**
- Modify: `src/agent/questions.rs` (make `GUARD_YES_MEANING`, `GUARD_NO_MEANING` `pub`)
- Modify: `src/bin/eval_judgments.rs` (local consts ~line 149; the perception probe ~line 552; tests)
- Test: `src/bin/eval_judgments.rs` `mod tests`

**Interfaces:**
- Consumes: `autobees::agent::labels::{PERCEPTION_INSTRUCTIONS, PERCEPTION_OPTIONS}`; `autobees::agent::questions::{GUARD_NO_MEANING, GUARD_YES_MEANING}`.
- Produces: `fn perception_question() -> typesafe_sdk::Question` in `eval_judgments.rs`, used by the loop and by the test.

- [ ] **Step 1: Write the failing tests**

  ```rust
  #[test]
  fn the_guard_variant_uses_the_production_criteria() {
      let (_, ask, _) = guard_variants("x").into_iter().find(|(name, _, _)| *name == "noul_engine").unwrap();
      match ask {
          Ask::Noul { yes, no, .. } => {
              assert_eq!(yes.as_deref(), Some(GUARD_YES_MEANING));
              assert_eq!(no.as_deref(), Some(GUARD_NO_MEANING));
          }
          _ => panic!("noul_engine is a noul"),
      }
  }

  #[test]
  fn the_perception_probe_uses_the_production_options() {
      let wire = serde_json::to_value(perception_question()).unwrap();
      assert_eq!(wire["criteria"]["opportunity"], PERCEPTION_OPTIONS[0].description);
      assert_eq!(wire["criteria"]["no_edge"], PERCEPTION_OPTIONS[1].description);
  }
  ```

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --bin eval_judgments`
  Expected: FAIL to compile — `perception_question` does not exist; the guard test fails on `GUARD_NO_MEANING` not being in scope.

- [ ] **Step 3: Implement the parity**

  Delete the local `GUARD_YES`/`GUARD_NO`; use the production constants in `noul_engine`. Build `perception_question()` from `PERCEPTION_INSTRUCTIONS` and `PERCEPTION_OPTIONS` (each label with `Some(JsonContent::from(description))`) and call it in the perception loop instead of the inline `Question::choice`. Leave the `noul_refusal`, `choice_role`, `choice_role_engine_first` and `score_role` variants alone; they are deliberate alternatives, not the production question.

- [ ] **Step 4: Run to verify they pass**

  Run: `cargo test --jobs 2 --bin eval_judgments`, `cargo build --jobs 2 --bins`, and `cargo clippy --jobs 2 --all-targets`
  Expected: PASS and no clippy warnings; the bin builds without touching the server.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/questions.rs src/bin/eval_judgments.rs
  git commit -m "test(eval): ask the production judgement wording"
  ```

---

### Task 7: Record the decision

**Files:**
- Create: `docs/adr/0008-judge-labels-are-closed-and-described.md`
- Modify: `docs/PORT-CANDIDATES-BEEBOTS.md` (the `src/ai/laya_labels.ts` row, ~line 740)
- Modify: `GLOSSARY.md` (after **Perception gate**)

- [ ] **Step 1: Write ADR 0008**

  Follow the shape of `docs/adr/0007-perception-reads-structured-state.md`: Status `accepted. Decided 2026-11-18.` Context cites finding 2 (unknown label read as opportunity), finding 3 (bare labels), finding 5 (polarity nouls) from the spec, and ADR 0007's measurement that the resident checkpoint does not know `opportunity`/`no_edge`. Decision: one label table in `agent::labels`; every `choice` option carries a description; the perception label is a closed enum and an unrecognised label is no judgement; news ranking labels are positions with the title as description, capped at `NEWS_MAX_OPTIONS` and deduplicated; both direction nouls name their sides; the worker confidence read is a described question in `questions.rs`; eval imports the same table. Consequences: the questions changed, so every pre-change threshold and archived eval result is on the old encoding and not comparable — re-tune with `eval_judgments` before trusting a gate; an unknown label now costs a deep loop instead of silently approving; the news cap is a token-budget figure (`head_max_len` 192, ~22 tokens per option at 8) and not a relevance one; **the label table makes the question well-formed, and a different checkpoint is what would make it answerable — that is a separate decision (ADR 0007) and not part of this**.

- [ ] **Step 2: Correct the port table**

  Replace the `src/ai/laya_labels.ts` row with: the *closed label table* idea is adopted in `src/agent/labels.rs` (ADR 0008); beebots' 74-label menu map is **not** ported, because it presumes keeping `laya-beebots-futures`, which ADR 0007 leaves as an owner decision.

- [ ] **Step 3: Add the glossary entry**

  After **Perception gate**:

  ```markdown
  **Option label**:
  The string a `choice` question offers and the model returns verbatim, paired with the description
  the model reads. The table is code-owned (`agent::labels`); a label the table does not know is no
  judgement, never an answer.
  _Avoid_: class, tag, category, option name
  ```

- [ ] **Step 4: Verify the docs build nothing and the links resolve**

  Run: `grep -n "Status: accepted" docs/adr/0008-judge-labels-are-closed-and-described.md` and `grep -n "0008" docs/PORT-CANDIDATES-BEEBOTS.md`
  Expected: the ADR exists with its status line; the port row now names ADR 0008.

- [ ] **Step 5: Commit**

  ```bash
  git add docs/adr/0008-judge-labels-are-closed-and-described.md docs/PORT-CANDIDATES-BEEBOTS.md GLOSSARY.md
  git commit -m "docs: record the closed judge label table"
  ```

---

### Task 8: The worker memo's confidence asks a described question

**Files:**
- Modify: `src/agent/questions.rs` (two consts and `worker_confidence_asks()`, after `contract_breaches`)
- Modify: `src/agent/workers.rs` (the confidence read, ~line 305)
- Test: `src/agent/questions.rs` test module; `tests/workers.rs`

**Interfaces:**
- Consumes: `Judge::nouls`, `NoulAsk::with_criteria`.
- Produces:
  ```rust
  /// The question the worker's own reading is graded by, named `support`.
  #[must_use]
  pub fn worker_confidence_asks() -> [NoulAsk; 1];
  ```
  `workers.rs` reads `answers.get("support").copied()`, falling back to `0.5` on a judge error or a missing name — the fallback that exists today.

- [ ] **Step 1: Write the failing tests**

  In `src/agent/questions.rs` (extend the test module's `use super::{…}` list with `worker_confidence_asks`):

  ```rust
  #[test]
  fn the_worker_confidence_question_names_both_sides() {
      let asks = worker_confidence_asks();
      assert_eq!(asks.len(), 1);
      assert_eq!(asks[0].name, "support");
      let yes = asks[0].yes.as_deref().expect("the true side must be named");
      let no = asks[0].no.as_deref().expect("the false side must be named");
      assert!(yes.contains("numbers"), "yes names the supported side: {yes}");
      assert!(no.contains("no data"), "no names the unsupported side: {no}");
  }
  ```

  In `tests/workers.rs`, a judge that answers only through `nouls` (extend the existing imports with `ChoiceOutcome`, `NoulAsk`, `NoulOutcome` and `ChoiceOption`):

  ```rust
  struct AskOnly {
      p: f64,
      asks: std::sync::Mutex<Vec<NoulAsk>>,
  }

  #[async_trait]
  impl Judge for AskOnly {
      async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
          Err("this judge answers only through nouls".into())
      }
      async fn choice(&self, _s: &str, _i: &str, _o: &[ChoiceOption<'_>])
          -> Result<ChoiceOutcome, String> { Err("no choice".into()) }
      async fn nouls(&self, _state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
          self.asks.lock().unwrap().extend(asks.iter().cloned());
          Ok(asks.iter().map(|ask| (ask.name.clone(), self.p)).collect())
      }
  }

  #[tokio::test]
  async fn worker_confidence_is_asked_with_named_sides() {
      let memory = Memory::in_memory().unwrap();
      let ledger = Ledger::default();
      let marks = HashMap::new();
      let ask_only = Arc::new(AskOnly { p: 0.72, asks: std::sync::Mutex::new(Vec::new()) });
      let ctx = make_ctx(&memory, &ledger, &marks);

      let memo = service(Some(ask_only.clone() as Arc<dyn Judge>))
          .spawn(spec("scout", 5_000), &ctx)
          .await;

      assert!((memo.confidence - 0.72).abs() < 1e-9,
          "a judge that answers only through nouls must still count");
      let asks = ask_only.asks.lock().unwrap().clone();
      assert_eq!(asks.len(), 1);
      assert_eq!(asks[0].name, "support");
      assert!(asks[0].yes.is_some() && asks[0].no.is_some());
  }
  ```

- [ ] **Step 2: Run to verify they fail**

  Run: `cargo test --jobs 2 --lib agent::questions::tests::the_worker_confidence` and `cargo test --jobs 2 --test workers worker_confidence_is_asked`
  Expected: the first fails to compile (`worker_confidence_asks` missing); the second fails with `memo.confidence == 0.5`, because the worker still calls `noul`.

- [ ] **Step 3: Implement**

  In `questions.rs`, in its own section after the guard questions, add the question in one place with its two meanings:

  ```rust
  const WORKER_SUPPORT_INSTRUCTIONS: &str =
      "Is this finding well-supported by the data the worker fetched, with concrete numbers?";
  const WORKER_SUPPORT_YES: &str = "the memo states concrete numbers drawn from the data it fetched";
  const WORKER_SUPPORT_NO: &str = "the memo reads as an opinion, repeats the question, or cites no data";
  ```

  and `worker_confidence_asks()` returning one `NoulAsk::noul("support", WORKER_SUPPORT_INSTRUCTIONS)` with those criteria. In `workers.rs`, replace the `judge.noul(...)` read with `judge.nouls(&decision.rationale, &asks)`, mapping `Some(p) => p` and everything else to `0.5`. Delete the inline instruction string from `workers.rs`; the wording now lives with every other question.

- [ ] **Step 4: Run to verify they pass**

  Run: `cargo test --jobs 2 --lib agent::questions`, `cargo test --jobs 2 --test workers`, `cargo clippy --jobs 2 --all-targets`
  Expected: PASS (`worker_memo_gets_real_confidence` and `worker_without_judge_uses_default_confidence` keep their behaviour), no new clippy warnings.

- [ ] **Step 5: Commit**

  ```bash
  git add src/agent/questions.rs src/agent/workers.rs tests/workers.rs
  git commit -m "fix(agent): name both sides of the worker confidence question"
  ```

---

## After this plan: the checkpoint is a separate decision

This plan ends with every label the engine sends closed and described. It does **not** make
`laya-beebots-futures` able to answer them: ADR 0007 measured that checkpoint as out of vocabulary
and out of distribution, and Laya's own README says a fine-tune is a specialisation, with base
checkpoints near chance on a new typed decision. The order after Task 8 is:

1. **Freeze the table** (Global Constraints). No label text changes once collection starts.
2. **Shadow the gate**: `AGENT_PERCEPTION_GATE=1.0` stops the skip and keeps the archive, so the
   question costs no decision while the dataset accrues.
3. **Instrument one field**: the archive carries the model's reading, not the engine's verdict for
   the same tick. Without that field the dataset cannot be labelled.
4. **Measure before training**: `eval_judgments` on post-change states with the current checkpoint
   and with the base `convaiinnovations/laya`; a few hundred states, not sixteen.
5. **Specialise only after that**: `fit` first (seconds, a few dozen rows, served by `laya.Agent`,
   not by `/v1/systemone`), a `laya-train` fine-tune only if the fit plateaus, and a new checkpoint
   id (`laya-autobees-perception`) rather than retraining beebots' weights.

