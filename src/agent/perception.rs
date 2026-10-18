use async_trait::async_trait;

/// A single-shot typed judgment (Jev over `POST /v1/systemone`).
#[async_trait]
pub trait JudgeTransport: Send + Sync {
    async fn judge(&self, state: &str, question: &str) -> Result<f64, String>;
}

#[derive(Debug, Clone, Default)]
pub struct Perception {
    pub score: f64,
    pub confidence: f64,
    pub flags: Vec<String>,
}

/// Fail-closed perception: a transport error is an empty scan, never a trade.
pub async fn perceive(transport: &dyn JudgeTransport, snapshot: &str) -> Perception {
    match transport
        .judge(snapshot, "Is there a tradable opportunity right now?")
        .await
    {
        Ok(score) => {
            let flags = if score >= 0.6 {
                vec!["opportunity".into()]
            } else {
                Vec::new()
            };
            Perception {
                score,
                confidence: score,
                flags,
            }
        }
        Err(_) => Perception::default(),
    }
}

/// HTTP client for TypeSafe's evaluation endpoint.
pub struct HttpJudge {
    client: reqwest::Client,
    base: String,
    api_key: Option<String>,
    model: String,
    timeout: std::time::Duration,
}

impl HttpJudge {
    pub fn new(
        base: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        timeout_ms: u64,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            base: base.into(),
            api_key,
            model: model.into(),
            timeout: std::time::Duration::from_millis(timeout_ms.max(100)),
        }
    }
}

#[async_trait]
impl JudgeTransport for HttpJudge {
    async fn judge(&self, state: &str, question: &str) -> Result<f64, String> {
        let body = serde_json::json!({
            "state": state,
            "model": self.model,
            "questions": {
                "opportunity": {
                    "type": "noul",
                    "instructions": question
                }
            }
        });
        let mut request = self
            .client
            .post(format!("{}/v1/systemone", self.base.trim_end_matches('/')))
            .timeout(self.timeout)
            .json(&body);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let resp = request.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("systemone status {}", resp.status()));
        }
        let value: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        value["answers"]["opportunity"]["noul"]
            .as_f64()
            .ok_or_else(|| "missing noul answer".to_string())
    }
}
