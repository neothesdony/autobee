use std::collections::HashMap;

use async_trait::async_trait;
use typesafe_sdk::{Client, Question};

use crate::market::rss_news::Headline;

/// One calibrated yes/no judgment.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoulOutcome {
    /// P(yes), 0..1.
    pub p: f64,
}

/// One calibrated single-label judgment.
#[derive(Debug, Clone, Default)]
pub struct ChoiceOutcome {
    /// Winning label.
    pub label: String,
    /// Probability assigned to the winning label, 0..1.
    pub confidence: f64,
    /// Probability for every label.
    pub probabilities: HashMap<String, f64>,
}

/// A single-shot typed judgment (Jev over `POST /v1/systemone`).
#[async_trait]
pub trait Judge: Send + Sync {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String>;
    async fn choice(
        &self,
        state: &str,
        instructions: &str,
        labels: &[&str],
    ) -> Result<ChoiceOutcome, String>;
}

#[derive(Debug, Clone, Default)]
pub struct Perception {
    /// P("opportunity"), 0..1.
    pub opportunity: f64,
    /// Probability assigned to the winning label, 0..1.
    pub confidence: f64,
    /// `["opportunity"]` when the opportunity probability clears the gate.
    pub flags: Vec<String>,
}

/// The question the judge is asked about a trade's reading.
///
/// One narrow question, not a taxonomy: the model is good at this and bad
/// at a seven-way classification over prose written by another model. The
/// answer is a calibrated probability, which the code thresholds.
pub const REVERSION_QUESTION: &str = "Does this trade win if price REVERTS toward a level it has moved away from (stretched, oversold, overbought, washing out), rather than continuing in its current direction?";

/// How likely it is that `thesis` describes a reversion trade.
///
/// `None` means NO JUDGMENT: the judge failed, or there was no thesis to
/// read. The caller must then use the safe default rather than guess.
pub async fn reversion_probability(judge: &dyn Judge, thesis: &str) -> Option<f64> {
    if thesis.trim().is_empty() {
        return None;
    }
    match judge.noul(thesis, REVERSION_QUESTION).await {
        Ok(outcome) => Some(outcome.p),
        Err(_) => None,
    }
}

/// What the judge made of one coin's headlines.
#[derive(Debug, Clone, Default)]
pub struct NewsJudgement {
    /// The candidate headlines the judge ranked as being about the coin.
    pub relevant: Vec<String>,
    /// P(any of the candidates is about this coin), 0..1. The existence
    /// check: a feed that says nothing about this coin reads low here even
    /// when some candidate ranks first.
    pub about: f64,
}

/// A candidate whose ranking probability clears this is about the coin.
///
/// The ranking is a Choice distribution over the candidates, so its
/// probabilities always sum to 1 and some candidate ranks first even when
/// none of them is about the coin. The threshold is what separates "this
/// headline is about BTC" from "this headline is the closest of a bad
/// set". It is code-owned, and it is a threshold to tune against the
/// live feed, not a rule the judge writes.
const NEWS_RELEVANCE_THRESHOLD: f64 = 0.5;

/// Which of `candidates` are about `coin`.
///
/// Two questions over the same state, in one request: a Choice that RANKS
/// the candidates by how well each is about the coin, and a Noul that says
/// whether ANY of them is about the coin at all. The ranking alone cannot
/// tell a real match from the closest irrelevant candidate, because Choice
/// probabilities always sum to 1.
///
/// `None` means NO JUDGMENT: the judge failed, or there was nothing to
/// read. The caller must fall back to the deterministic reading.
pub async fn judge_news(
    judge: &dyn Judge,
    coin: &str,
    candidates: &[Headline],
) -> Option<NewsJudgement> {
    if candidates.is_empty() {
        return None;
    }
    let titles: Vec<String> = candidates.iter().map(|h| h.title.clone()).collect();
    let label_refs: Vec<&str> = titles.iter().map(String::as_str).collect();
    let state = titles.join("\n");

    // The ranking: which of these headlines is about this coin? The options
    // ARE the candidate titles, so the answer is a title the code already
    // holds, copied verbatim.
    let ranking = judge
        .choice(
            &state,
            &format!("Which of these headlines is about {coin}?"),
            &label_refs,
        )
        .await
        .ok()?;

    // The existence check: does any of them say anything about this coin?
    let about = judge
        .noul(
            &state,
            &format!("Does any of these headlines concern {coin}?"),
        )
        .await
        .ok()?
        .p;

    let relevant: Vec<String> = titles
        .iter()
        .filter(|title| {
            ranking
                .probabilities
                .get(*title)
                .is_some_and(|p| *p >= NEWS_RELEVANCE_THRESHOLD)
        })
        .cloned()
        .collect();

    Some(NewsJudgement { relevant, about })
}

/// Fail-closed perception: a judge error is an empty scan, never a trade.
///
/// `None` means NO JUDGEMENT: the judge failed. That is a different thing
/// from a reading of "no edge", and the caller must be able to tell them
/// apart — a failed perception is not evidence of an absence of an edge.
pub async fn perceive(judge: &dyn Judge, snapshot: &str, gate: f64) -> Option<Perception> {
    let instructions = "Is there a tradable opportunity right now, or is there no edge?";
    match judge
        .choice(snapshot, instructions, &["opportunity", "no_edge"])
        .await
    {
        Ok(choice) => {
            let opportunity = choice
                .probabilities
                .get("opportunity")
                .copied()
                .unwrap_or_else(|| {
                    if choice.label == "opportunity" {
                        choice.confidence
                    } else {
                        0.0
                    }
                });
            Some(Perception {
                opportunity,
                confidence: choice.confidence,
                flags: if opportunity >= gate {
                    vec!["opportunity".into()]
                } else {
                    Vec::new()
                },
            })
        }
        Err(_) => None,
    }
}

/// TypeSafe client over the community `typesafe-sdk` crate. It speaks the same
/// `POST /v1/systemone` wire contract as the raw reqwest path it replaced, but
/// with typed questions/answers and built-in retry, backoff and redaction.
pub struct HttpJudge {
    client: Client,
}

impl HttpJudge {
    /// Build a System One client. A missing key is replaced with a harmless
    /// placeholder so self-hosted servers that do not check auth keep working;
    /// the official API needs the real key, which the caller passes through.
    pub fn new(
        base: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        timeout_ms: u64,
    ) -> Result<Self, String> {
        let base = base.into();
        let client = Client::builder()
            .api_key(api_key.unwrap_or_else(|| "local".to_string()))
            .base_url(base)
            .model(model.into())
            .timeout(std::time::Duration::from_millis(timeout_ms.max(100)))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Judge for HttpJudge {
    async fn noul(&self, state: &str, instructions: &str) -> Result<NoulOutcome, String> {
        let response = self
            .client
            .system_one(state, [("q", Question::noul(instructions))])
            .await
            .map_err(|e| e.to_string())?;
        response
            .noul("q")
            .map(|answer| NoulOutcome { p: answer.noul })
            .map_err(|e| e.to_string())
    }

    async fn choice(
        &self,
        state: &str,
        instructions: &str,
        labels: &[&str],
    ) -> Result<ChoiceOutcome, String> {
        let criteria: Vec<(String, Option<typesafe_sdk::JsonContent>)> = labels
            .iter()
            .map(|label| ((*label).to_string(), None))
            .collect();
        let response = self
            .client
            .system_one(state, [("q", Question::choice(instructions, criteria))])
            .await
            .map_err(|e| e.to_string())?;
        let answer = response.choice("q").map_err(|e| e.to_string())?;
        Ok(ChoiceOutcome {
            label: answer.choice.clone(),
            confidence: answer.confidence,
            probabilities: answer.probabilities.clone().into_iter().collect(),
        })
    }
}

/// In-process scripted judge for tests. `choice: None` is an error so a test
/// that only scripts a noul cannot accidentally pass a choice assertion.
#[derive(Debug, Default)]
pub struct FakeJudge {
    pub noul_p: f64,
    pub choice: Option<ChoiceOutcome>,
    pub err: bool,
}

#[async_trait]
impl Judge for FakeJudge {
    async fn noul(&self, _state: &str, _instructions: &str) -> Result<NoulOutcome, String> {
        if self.err {
            return Err("fake error".into());
        }
        Ok(NoulOutcome { p: self.noul_p })
    }

    async fn choice(
        &self,
        _state: &str,
        _instructions: &str,
        _labels: &[&str],
    ) -> Result<ChoiceOutcome, String> {
        if self.err {
            return Err("fake error".into());
        }
        self.choice
            .clone()
            .ok_or_else(|| "no scripted choice".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(label: &str, confidence: f64, probs: &[(&str, f64)]) -> ChoiceOutcome {
        ChoiceOutcome {
            label: label.into(),
            confidence,
            probabilities: probs
                .iter()
                .map(|(name, p)| ((*name).to_string(), *p))
                .collect(),
        }
    }

    #[tokio::test]
    async fn fake_judge_returns_scripted_choice() {
        let judge = FakeJudge {
            noul_p: 0.7,
            choice: Some(choice("trend", 0.9, &[("trend", 0.9), ("news", 0.1)])),
            ..Default::default()
        };
        let outcome = judge.choice("s", "q", &["trend", "news"]).await.unwrap();
        assert_eq!(outcome.label, "trend");
        assert_eq!(outcome.confidence, 0.9);
        let noul = judge.noul("s", "q").await.unwrap();
        assert!((noul.p - 0.7).abs() < 1e-9);
    }

    #[tokio::test]
    async fn fake_judge_choice_none_is_err() {
        let judge = FakeJudge {
            err: false,
            ..Default::default()
        };
        assert!(judge.choice("s", "q", &["a"]).await.is_err());
    }

    #[tokio::test]
    async fn perceive_confident_no_edge_is_not_flagged() {
        let judge = FakeJudge {
            choice: Some(choice(
                "no_edge",
                0.9,
                &[("opportunity", 0.1), ("no_edge", 0.9)],
            )),
            ..Default::default()
        };
        let perception = perceive(&judge, "equity=100", 0.5).await.unwrap();
        assert_eq!(perception.flags, Vec::<String>::new());
        assert!((perception.opportunity - 0.1).abs() < 1e-9);
        assert!((perception.confidence - 0.9).abs() < 1e-9);
    }

    #[tokio::test]
    async fn perceive_opportunity_is_flagged() {
        let judge = FakeJudge {
            choice: Some(choice(
                "opportunity",
                0.85,
                &[("opportunity", 0.85), ("no_edge", 0.15)],
            )),
            ..Default::default()
        };
        let perception = perceive(&judge, "equity=100", 0.5).await.unwrap();
        assert_eq!(perception.flags, vec!["opportunity"]);
    }

    #[tokio::test]
    async fn perceive_error_is_fail_closed() {
        let judge = FakeJudge {
            err: true,
            ..Default::default()
        };
        // A failed perception is NO JUDGEMENT, not a reading of "no edge".
        // The caller must be able to tell them apart: a default of 0.0
        // would read as "no edge" and skip the deep loop.
        assert!(perceive(&judge, "equity=100", 0.5).await.is_none());
    }

    #[tokio::test]
    async fn perceive_missing_opportunity_probability_is_not_flagged() {
        let judge = FakeJudge {
            choice: Some(choice("no_edge", 0.9, &[("no_edge", 0.9)])),
            ..Default::default()
        };
        let perception = perceive(&judge, "equity=100", 0.5).await.unwrap();
        assert!((perception.opportunity - 0.0).abs() < 1e-9);
        assert_eq!(perception.flags, Vec::<String>::new());
    }

    #[tokio::test]
    async fn perceive_opportunity_winner_without_probability_uses_confidence() {
        // Winner is "opportunity" but the probabilities map omits it: fall back
        // to the winner's confidence rather than treating it as no-edge.
        let judge = FakeJudge {
            choice: Some(choice("opportunity", 0.85, &[("no_edge", 0.15)])),
            ..Default::default()
        };
        let perception = perceive(&judge, "equity=100", 0.5).await.unwrap();
        assert!((perception.opportunity - 0.85).abs() < 1e-9);
        assert_eq!(perception.flags, vec!["opportunity"]);
    }

    /// The judge ranks the candidates and says whether any of them is about
    /// the coin. A judge that cannot answer yields no judgement, and the
    /// caller falls back to the deterministic reading.
    #[tokio::test]
    async fn judge_news_ranks_the_candidates_and_reads_the_coin() {
        let judge = FakeJudge {
            choice: Some(choice(
                "Bitcoin surges past ATH",
                0.9,
                &[
                    ("Bitcoin surges past ATH", 0.8),
                    ("Unrelated headline", 0.05),
                ],
            )),
            noul_p: 0.85,
            ..Default::default()
        };
        let candidates = vec![
            crate::market::rss_news::Headline {
                title: "Bitcoin surges past ATH".into(),
                ts: 0,
            },
            crate::market::rss_news::Headline {
                title: "Unrelated headline".into(),
                ts: 0,
            },
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert_eq!(
            judgement.relevant,
            vec!["Bitcoin surges past ATH".to_string()],
            "only the headline the judge ranked as being about the coin survives"
        );
        assert!((judgement.about - 0.85).abs() < 1e-9);
    }

    /// A judge error means NO JUDGMENT, not a neutral reading. The caller
    /// must be able to tell the two apart.
    #[tokio::test]
    async fn a_judge_failure_yields_no_news_judgement() {
        let judge = FakeJudge {
            err: true,
            ..Default::default()
        };
        let candidates = vec![crate::market::rss_news::Headline {
            title: "Bitcoin surges past ATH".into(),
            ts: 0,
        }];

        assert!(judge_news(&judge, "BTCUSDT", &candidates).await.is_none());
    }

    /// A feed that says nothing about this coin is not a silent abstention:
    /// the judge says so with a low probability, and the code reads that as
    /// "no news", which is a real reading of "neutral".
    #[tokio::test]
    async fn a_feed_with_nothing_about_the_coin_reads_as_no_news() {
        let judge = FakeJudge {
            choice: Some(choice(
                "Unrelated headline",
                0.2,
                &[
                    ("Bitcoin surges past ATH", 0.1),
                    ("Unrelated headline", 0.15),
                ],
            )),
            noul_p: 0.05,
            ..Default::default()
        };
        let candidates = vec![
            crate::market::rss_news::Headline {
                title: "Bitcoin surges past ATH".into(),
                ts: 0,
            },
            crate::market::rss_news::Headline {
                title: "Unrelated headline".into(),
                ts: 0,
            },
        ];

        let judgement = judge_news(&judge, "BTCUSDT", &candidates).await.unwrap();

        assert!(
            judgement.relevant.is_empty(),
            "nothing clears the relevance threshold: {:?}",
            judgement.relevant
        );
        assert!((judgement.about - 0.05).abs() < 1e-9);
    }
}
