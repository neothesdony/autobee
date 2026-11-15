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
        _labels: &[&str],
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
    let news = FakeNews {
        items: vec![
            headline("Bitcoin crashes to a three-month low"),
            headline("Bitcoin selloff tests resolve of committed investors"),
            headline("Bitcoin ETFs lose one billion for the second week"),
        ],
        histogram: vec![0, 1, 2],
    };
    let labels: Vec<&str> = news.items.iter().map(|h| h.title.as_str()).collect();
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
