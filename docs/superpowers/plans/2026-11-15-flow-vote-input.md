# Flow vote: corrected input — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the flow channel's mention count a code-owned fact so the worker's own news judgment can reach the quorum again.

**Architecture:** Three edits. The news tool stops blanking the deterministic mention histogram on the judged path and emits the count as a top-level scalar; the worker memo keeps that scalar when merging the model's metrics; the flow question tells the worker the count comes from the tool. The quorum arithmetic, `MIN_AGREEMENTS`, and the channel set are untouched.

**Tech Stack:** Rust 2024 (rust-version 1.85), tokio async tests, `async-trait`, `serde_json`, `rust_decimal`.

**Spec:** `docs/superpowers/specs/2026-11-15-flow-vote-input-design.md`

## Global Constraints

- Rust edition 2024, `rust-version = "1.85"`; no new dependencies.
- The memo key must be exactly `mentions`: `evidence_report` reads `memo.numbers["mentions"]` (`src/agent/sizing.rs:195-200`).
- The count comes from the deterministic 24 h histogram (`NewsReading.mentions`), never from the judge's relevance set.
- `NEWS_MIN_MENTIONS = 2`, `MIN_AGREEMENTS = 2`, and `CHANNEL_KEYS` must not change.
- Every task ends with `cargo test` green and one commit.

## Review Focus

- A judged read whose relevance set is empty: the count must still be the alias-matched histogram, not Laya's `relevant.len()` — that is the exact November failure. Test: Task 1, `the_news_tool_reports_the_coin_mention_count`.
- A judge transport failure: the count and histogram must survive on the keyword path. Test: Task 1, `a_failed_judge_keeps_the_mention_count`.
- A coin the feed never names: count 0, and the flow channel abstains rather than voting on a macro read. Test: Task 1, `a_coin_with_no_reading_reports_zero`.
- A worker that omits metrics or reports its own count: the memo must still carry the tool's count. Test: Task 2, both tests.
- A macro news call: no per-coin count may be emitted. Test: Task 1, `a_macro_news_read_carries_no_coin_count`.

---

### Task 1: The news tool reports the coin's mention count

**Files:**
- Create: `tests/news_tool.rs`
- Modify: `src/agent/tools.rs:657-700`

**Interfaces:**
- Consumes: `NewsApi::reading(&[String]) -> HashMap<String, NewsReading>` (deterministic histogram, already computed in the arm), `perception::judge_news`.
- Produces: the per-coin news response gains a top-level `"mentions": u32` (histogram sum) and the judged `NewsReading.mentions` keeps the histogram instead of `Vec::new()`.

- [x] **Step 1: Write the failing tests**

Create `tests/news_tool.rs`:

```rust
use std::collections::HashMap;

use async_trait::async_trait;
use autobees::agent::memory::Memory;
use autobees::agent::perception::{ChoiceOutcome, Judge, NoulOutcome};
use autobees::agent::tools::{call, ToolCtx, ToolName};
use autobees::ledger::Ledger;
use autobees::market::rss_news::{Headline, NewsApi, NewsReading};
use serde_json::json;

struct FakeNews {
    items: Vec<Headline>,
    histogram: Vec<u32>,
}

#[async_trait]
impl NewsApi for FakeNews {
    async fn headlines(&self) -> Vec<Headline> {
        self.items.clone()
    }
    async fn reading(&self, coins: &[String]) -> HashMap<String, NewsReading> {
        coins
            .iter()
            .map(|coin| {
                (
                    coin.clone(),
                    NewsReading {
                        mentions: self.histogram.clone(),
                        sentiment: Some(0.0),
                        coin: Some(coin.clone()),
                        source: Some("keyword".into()),
                    },
                )
            })
            .collect()
    }
}

struct ScriptedJudge {
    outcome: Result<ChoiceOutcome, String>,
}

#[async_trait]
impl Judge for ScriptedJudge {
    async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
        Ok(NoulOutcome { p: 0.1 })
    }
    async fn choice(
        &self,
        _state: &str,
        _instructions: &str,
        labels: &[&str],
    ) -> Result<ChoiceOutcome, String> {
        self.outcome.clone()
    }
}

fn headline(title: &str) -> Headline {
    Headline {
        title: title.into(),
        ts: autobees::market::rss_news::now_secs(),
    }
}

fn ctx_for<'a>(
    memory: &'a Memory,
    ledger: &'a Ledger,
    marks: &'a HashMap<String, rust_decimal::Decimal>,
    news: &'a FakeNews,
    judge: &'a ScriptedJudge,
) -> ToolCtx<'a> {
    ToolCtx {
        trend_cal: None,
        memory,
        market: None,
        executor: None,
        ledger,
        marks,
        worker: false,
        workers: None,
        news: Some(news),
        archive: None,
        spawned: None,
        max_workers: 0,
        universe_max: 0,
        bus: None,
        judge: Some(judge),
        playbook_auto_approve: false,
    }
}

#[tokio::test]
async fn the_news_tool_reports_the_coin_mention_count() {
    let items = vec![
        headline("Bitcoin crashes to a three-month low"),
        headline("Bitcoin selloff tests resolve of committed investors"),
        headline("Bitcoin ETFs lose one billion for the second week"),
    ];
    let labels: Vec<&str> = items.iter().map(|h| h.title.as_str()).collect();
    let news = FakeNews {
        items,
        histogram: vec![0, 1, 2],
    };
    let judge = ScriptedJudge {
        outcome: Ok(ChoiceOutcome {
            label: labels[0].to_string(),
            confidence: 0.9,
            probabilities: labels
                .iter()
                .enumerate()
                .map(|(i, label)| ((*label).to_string(), if i == 0 { 0.9 } else { 0.0 }))
                .collect(),
        }),
    };
    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();

    let out = call(
        ToolName::News,
        json!({ "coin": "BTCUSDT" }),
        &ctx_for(&memory, &ledger, &marks, &news, &judge),
    )
    .await
    .expect("news");

    assert_eq!(out.0["mentions"], json!(3), "count is the histogram sum");
    assert_eq!(out.0["source"], json!("jev"));
    assert_eq!(
        out.0["reading"]["BTCUSDT"]["mentions"],
        json!([0, 1, 2]),
        "the judged reading keeps the histogram"
    );
}

#[tokio::test]
async fn a_failed_judge_keeps_the_mention_count() {
    let items = vec![headline("Bitcoin crashes")];
    let news = FakeNews {
        items,
        histogram: vec![0, 0, 2],
    };
    let judge = ScriptedJudge {
        outcome: Err("judge down".into()),
    };
    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();

    let out = call(
        ToolName::News,
        json!({ "coin": "BTCUSDT" }),
        &ctx_for(&memory, &ledger, &marks, &news, &judge),
    )
    .await
    .expect("news");

    assert_eq!(out.0["mentions"], json!(2));
    assert_eq!(out.0["source"], json!("keyword"));
}

#[tokio::test]
async fn a_macro_news_read_carries_no_coin_count() {
    let news = FakeNews {
        items: vec![headline("Bitcoin crashes")],
        histogram: vec![0, 1, 2],
    };
    let judge = ScriptedJudge {
        outcome: Err("unused".into()),
    };
    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();

    let out = call(
        ToolName::News,
        json!({ "coin": "macro" }),
        &ctx_for(&memory, &ledger, &marks, &news, &judge),
    )
    .await
    .expect("news");

    assert!(
        out.0.get("mentions").is_none(),
        "a macro read is not about one coin: {}",
        out.0
    );
}

#[tokio::test]
async fn a_coin_with_no_reading_reports_zero() {
    struct NoReading;
    #[async_trait]
    impl NewsApi for NoReading {
        async fn headlines(&self) -> Vec<Headline> {
            Vec::new()
        }
        async fn reading(&self, _coins: &[String]) -> HashMap<String, NewsReading> {
            HashMap::new()
        }
    }
    let news = NoReading;
    let judge = ScriptedJudge {
        outcome: Err("no candidates".into()),
    };
    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = ToolCtx {
        trend_cal: None,
        memory: &memory,
        market: None,
        executor: None,
        ledger: &ledger,
        marks: &marks,
        worker: false,
        workers: None,
        news: Some(&news),
        archive: None,
        spawned: None,
        max_workers: 0,
        universe_max: 0,
        bus: None,
        judge: Some(&judge),
        playbook_auto_approve: false,
    };

    let out = call(ToolName::News, json!({ "coin": "BTCUSDT" }), &ctx)
        .await
        .expect("news");
    assert_eq!(out.0["mentions"], json!(0), "fail closed, not abstain-open");
}
```

- [x] **Step 2: Run the tests to verify they fail**

Run: `cargo test --test news_tool`
Expected: FAIL — `out.0["mentions"]` is `Null` (`json!(3)`/`json!(2)`/`json!(0)` mismatch), and the judged-reading assertion sees `[]`.

- [x] **Step 3: Implement the count in `src/agent/tools.rs`**

In the per-coin arm, keep the deterministic histogram before the judge override and emit its sum. Replace the block between `let reading = news.reading(...)` and the `json!` at `src/agent/tools.rs:688-695` with:

```rust
let reading = news.reading(std::slice::from_ref(&topic)).await;
// The deterministic mention histogram for this coin, before the judge
// replaces the reading. It is the only count the code owns; the judge's
// relevance set is 0 or 1 titles at its 0.5 threshold and cannot serve.
let mentions = reading
    .get(&topic)
    .map(|reading| reading.mentions.clone())
    .unwrap_or_default();
let candidates = crate::market::rss_news::candidate_headlines(&items, &topic);
let (reading, source) = match ctx.judge {
    Some(judge) => match crate::agent::perception::judge_news(judge, &topic, &candidates).await {
        Some(judgement) => {
            let mut reading = reading;
            reading.insert(
                topic.clone(),
                crate::market::rss_news::NewsReading {
                    mentions: mentions.clone(),
                    sentiment: Some(judgement.sentiment),
                    coin: Some(topic.clone()),
                    source: Some("jev".into()),
                },
            );
            (reading, "jev")
        }
        None => (reading, "keyword"),
    },
    None => (reading, "keyword"),
};
let mention_count: u32 = mentions.iter().sum();
json!({
    "topic": &topic,
    "items": &candidates,
    "reading": &reading,
    "coin": &topic,
    "source": source,
    "mentions": mention_count,
})
```

- [x] **Step 4: Run the tests to verify they pass**

Run: `cargo test --test news_tool`
Expected: PASS (4 tests).

- [x] **Step 5: Run the whole suite**

Run: `cargo test`
Expected: PASS.

- [x] **Step 6: Commit**

```bash
git add tests/news_tool.rs src/agent/tools.rs
git commit -m "fix(news): report the coin's mention count to the flow worker"
```

---

### Task 2: The tool's count survives the worker's metrics

**Files:**
- Modify: `src/agent/workers.rs:310-315` (extract `memo_numbers`), `src/agent/workers.rs:502` (tests)
- Test: `src/agent/workers.rs` (`mod tests`)

**Interfaces:**
- Consumes: `collect_numbers(&Session)` (top-level tool scalars), `collect_metrics(&Session)` (the worker's final `metrics` object).
- Produces: `fn memo_numbers(session: &Session) -> HashMap<String, f64>` — the merged map, with any tool-supplied `mentions` re-applied last.

- [x] **Step 1: Write the failing tests**

Add to `src/agent/workers.rs` `mod tests`:

```rust
#[test]
fn the_tool_mention_count_beats_the_models() {
    let session = Session {
        messages: vec![
            ChatMessage {
                role: "tool".into(),
                content: Some(r#"{"mentions":3,"sma20":"1.5"}"#.into()),
                ..Default::default()
            },
            ChatMessage {
                role: "assistant".into(),
                content: Some(
                    r#"{"actions":[],"rationale":"x","metrics":{"mentions":0,"trend":1}}"#.into(),
                ),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let numbers = memo_numbers(&session);

    assert!((numbers["mentions"] - 3.0).abs() < 1e-9, "{numbers:?}");
    assert!((numbers["trend"] - 1.0).abs() < 1e-9, "metrics still apply");
    assert!((numbers["sma20"] - 1.5).abs() < 1e-9);
}

#[test]
fn a_tool_count_without_metrics_still_reaches_the_memo() {
    let session = Session {
        messages: vec![
            ChatMessage {
                role: "tool".into(),
                content: Some(r#"{"mentions":4}"#.into()),
                ..Default::default()
            },
            ChatMessage {
                role: "assistant".into(),
                content: Some(r#"{"actions":[],"rationale":"x"}"#.into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let numbers = memo_numbers(&session);

    assert!((numbers["mentions"] - 4.0).abs() < 1e-9, "{numbers:?}");
}
```

- [x] **Step 2: Run the tests to verify they fail**

Run: `cargo test --lib workers::tests`
Expected: FAIL — cannot find function `memo_numbers`.

- [x] **Step 3: Implement `memo_numbers` and use it in `spawn`**

Add beside `collect_metrics` in `src/agent/workers.rs`:

```rust
/// The memo's numbers: tool scalars, then the model's metrics, then the
/// tool's `mentions` again.
///
/// A channel count is data the tool reported, not a judgment: the model
/// decides the direction, and it may not overwrite the count it was given.
/// The live failure this prevents is real — a model read `mentions: []`,
/// wrote 0, and silenced the flow channel for two days.
fn memo_numbers(session: &Session) -> HashMap<String, f64> {
    let tool_numbers = collect_numbers(session);
    let code_mentions = tool_numbers.get("mentions").copied();
    let mut numbers = tool_numbers;
    numbers.extend(collect_metrics(session));
    if let Some(count) = code_mentions {
        numbers.insert("mentions".to_string(), count);
    }
    numbers
}
```

Replace the merge in `spawn` (`src/agent/workers.rs:310-315`) with:

```rust
let numbers = memo_numbers(&session);
```

- [x] **Step 4: Run the tests to verify they pass**

Run: `cargo test --lib workers::tests`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git add src/agent/workers.rs
git commit -m "fix(workers): the tool's mention count outranks the model's"
```

---

### Task 3: The flow question points at the tool's count

**Files:**
- Modify: `src/agent/channels.rs:52-60`
- Test: `src/agent/channels.rs` (`mod tests`, after `the_price_question_names_the_numbers_it_needs`)

**Interfaces:**
- Produces: the flow question names `mentions` as a value the news tool already reports, and keeps the `news_sentiment` and `mentions` metric contract.

- [x] **Step 1: Write the failing test**

Add to `src/agent/channels.rs` `mod tests`:

```rust
#[test]
fn the_flow_question_points_at_the_tool_count() {
    let q = Channel::Flow.question("BTCUSDT");
    assert!(q.contains("\"news_sentiment\""), "{q}");
    assert!(q.contains("\"mentions\""), "{q}");
    assert!(q.contains("the news tool reports"), "{q}");
    assert!(q.contains("BTCUSDT"), "{q}");
}
```

- [x] **Step 2: Run the test to verify it fails**

Run: `cargo test --lib channels::tests::the_flow_question_points_at_the_tool_count`
Expected: FAIL — the question has no "the news tool reports" phrase.

- [x] **Step 3: Rewrite the flow question**

Replace `Channel::Flow`'s `format!` in `src/agent/channels.rs:52-60` with:

```rust
Self::Flow => format!(
    "Scan recent news for {coin}. Return \
     {{\"actions\":[],\"rationale\":\"<headlines and numbers>\",\
     \"metrics\":{{\"news_sentiment\":1,\"mentions\":2}}}}. \
     news_sentiment: 1 bullish, 0 neutral, -1 bearish for {coin}: your \
     judgment over the headlines the tool returned. \
     mentions: use the count the news tool reports for {coin}; it counts \
     the separate recent items that name the coin by ticker or by name. \
     Do not recount them yourself and do not report zero when the tool \
     reports a count."
),
```

- [x] **Step 4: Run the test to verify it passes**

Run: `cargo test --lib channels::tests`
Expected: PASS.

- [x] **Step 5: Run the whole suite and clippy**

Run: `cargo test && cargo clippy --all-targets`
Expected: PASS, and no new clippy warnings (the tree already carries one pre-existing
`lib` warning, so do not pass `-D warnings`).

- [x] **Step 6: Commit**

```bash
git add src/agent/channels.rs
git commit -m "fix(channels): the flow question takes its count from the tool"
```

---

## Verification after all tasks

- [x] `cargo test` passes.
- [x] `git log --oneline -3` shows the three commits.
- [x] No change to `src/agent/sizing.rs`, `MIN_AGREEMENTS`, `CHANNEL_KEYS`, or `NEWS_MIN_MENTIONS` (`git diff --stat`).
- [ ] Live effect, after a redeploy: the next flow memos carry non-zero `mentions`, and `EVIDENCE` rows show `flow` votes again.
