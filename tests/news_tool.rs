use std::collections::HashMap;

use async_trait::async_trait;
use autobees::agent::labels::ChoiceOption;
use autobees::agent::memory::Memory;
use autobees::agent::perception::{ChoiceOutcome, Judge, NoulAsk, NoulOutcome, ScoreOutcome};
use autobees::agent::tools::{ToolCtx, ToolName, call};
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
    direction: Result<f64, String>,
    score: Result<ScoreOutcome, String>,
    asks: std::sync::Mutex<Vec<NoulAsk>>,
}

impl ScriptedJudge {
    fn asks(&self) -> Vec<NoulAsk> {
        self.asks.lock().unwrap().clone()
    }
}

#[async_trait]
impl Judge for ScriptedJudge {
    async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
        Ok(NoulOutcome { p: 0.1 })
    }
    async fn nouls(&self, _state: &str, asks: &[NoulAsk]) -> Result<HashMap<String, f64>, String> {
        self.asks.lock().unwrap().extend(asks.iter().cloned());
        let p = self.direction.as_ref().map_err(Clone::clone)?;
        Ok(asks.iter().map(|ask| (ask.name.clone(), *p)).collect())
    }
    async fn choice(
        &self,
        _state: &str,
        _instructions: &str,
        _options: &[ChoiceOption<'_>],
    ) -> Result<ChoiceOutcome, String> {
        self.outcome.clone()
    }

    async fn score(
        &self,
        _state: &str,
        _instructions: &str,
        _levels: &[&str],
    ) -> Result<ScoreOutcome, String> {
        self.score.clone()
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
    news: &'a dyn NewsApi,
    judge: &'a dyn Judge,
) -> ToolCtx<'a> {
    ToolCtx {
        trend_cal: None,
        memory,
        market: None,
        executor: None,
        ledger,
        marks,
        news: Some(news),
        archive: None,
        universe_max: 0,
        bus: None,
        judge: Some(judge),
        playbook_auto_approve: false,
        gate: autobees::agent::levels::GateParams::default(),
        now_ms: 0,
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
    let judge = ScriptedJudge {
        outcome: Ok(ChoiceOutcome {
            label: "h1".to_string(),
            confidence: 0.9,
            probabilities: [("h1".to_string(), 0.9), ("h2".to_string(), 0.0)]
                .into_iter()
                .collect(),
        }),
        direction: Ok(0.9),
        score: Ok(ScoreOutcome {
            probabilities: vec![0.0, 0.0, 0.0, 0.5, 0.5],
        }),
        asks: std::sync::Mutex::new(Vec::new()),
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
        direction: Ok(0.1),
        score: Err("judge down".into()),
        asks: std::sync::Mutex::new(Vec::new()),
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
        direction: Ok(0.1),
        score: Ok(ScoreOutcome {
            probabilities: vec![0.0, 0.0, 0.0, 0.5, 0.5],
        }),
        asks: std::sync::Mutex::new(Vec::new()),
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
    assert_eq!(out.0["source"], json!("jev"), "the macro read is judged");
    let sentiment = out.0["sentiment"].as_f64().expect("sentiment number");
    assert!(
        (sentiment - 1.0).abs() < 1e-9,
        "bullish macro reads +1: {sentiment}"
    );
}

#[tokio::test]
async fn a_failed_macro_judgment_falls_back_to_keyword() {
    let news = FakeNews {
        items: vec![headline("Bitcoin crashes")],
        histogram: vec![0, 1, 2],
    };
    let judge = ScriptedJudge {
        outcome: Err("unused".into()),
        direction: Err("judge down".into()),
        score: Err("judge down".into()),
        asks: std::sync::Mutex::new(Vec::new()),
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

    assert_eq!(
        out.0["source"],
        json!("keyword"),
        "a failed judgment is not a reading"
    );
    assert!(
        out.0["sentiment"].is_number(),
        "the keyword fallback still produces a finite sentiment: {}",
        out.0
    );
}

#[tokio::test]
async fn an_empty_feed_produces_a_neutral_keyword_read() {
    struct EmptyNews;
    #[async_trait]
    impl NewsApi for EmptyNews {
        async fn headlines(&self) -> Vec<Headline> {
            Vec::new()
        }
        async fn reading(&self, _coins: &[String]) -> HashMap<String, NewsReading> {
            HashMap::new()
        }
    }
    let news = EmptyNews;
    let judge = ScriptedJudge {
        outcome: Err("unused".into()),
        direction: Err("unused".into()),
        score: Err("must not be called".into()),
        asks: std::sync::Mutex::new(Vec::new()),
    };
    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = ctx_for(&memory, &ledger, &marks, &news, &judge);
    let out = call(ToolName::News, json!({ "coin": "macro" }), &ctx)
        .await
        .expect("news");
    assert_eq!(out.0["source"], json!("keyword"));
    assert_eq!(out.0["sentiment"], json!(0.0));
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
        direction: Ok(0.1),
        score: Err("no candidates".into()),
        asks: std::sync::Mutex::new(Vec::new()),
    };
    let memory = Memory::in_memory().expect("memory");
    let ledger = Ledger::default();
    let marks = HashMap::new();
    let ctx = ctx_for(&memory, &ledger, &marks, &news, &judge);

    let out = call(ToolName::News, json!({ "coin": "BTCUSDT" }), &ctx)
        .await
        .expect("news");
    assert_eq!(out.0["mentions"], json!(0), "fail closed, not abstain-open");
}
