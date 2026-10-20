use std::collections::HashMap;

use async_trait::async_trait;
use typesafe_sdk::{Client, Question};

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

/// Fail-closed perception: a judge error is an empty scan, never a trade.
pub async fn perceive(judge: &dyn Judge, snapshot: &str, gate: f64) -> Perception {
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
            Perception {
                opportunity,
                confidence: choice.confidence,
                flags: if opportunity >= gate {
                    vec!["opportunity".into()]
                } else {
                    Vec::new()
                },
            }
        }
        Err(_) => Perception::default(),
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
        let perception = perceive(&judge, "equity=100", 0.5).await;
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
        let perception = perceive(&judge, "equity=100", 0.5).await;
        assert_eq!(perception.flags, vec!["opportunity"]);
    }

    #[tokio::test]
    async fn perceive_error_is_fail_closed() {
        let judge = FakeJudge {
            err: true,
            ..Default::default()
        };
        let perception = perceive(&judge, "equity=100", 0.5).await;
        assert_eq!(perception.flags, Vec::<String>::new());
        assert_eq!(perception.confidence, 0.0);
    }

    #[tokio::test]
    async fn perceive_missing_opportunity_probability_is_not_flagged() {
        let judge = FakeJudge {
            choice: Some(choice("no_edge", 0.9, &[("no_edge", 0.9)])),
            ..Default::default()
        };
        let perception = perceive(&judge, "equity=100", 0.5).await;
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
        let perception = perceive(&judge, "equity=100", 0.5).await;
        assert!((perception.opportunity - 0.85).abs() < 1e-9);
        assert_eq!(perception.flags, vec!["opportunity"]);
    }
}
