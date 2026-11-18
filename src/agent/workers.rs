use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Semaphore;

use crate::agent::brain::{Budget, ChatMessage, ChatToolBrain, ChatTransport, Session};
use crate::agent::memory::WorkerRecord;
use crate::agent::perception::Judge;
use crate::agent::spend::SpendTracker;
use crate::agent::tools::{ToolCtx, ToolName};

#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub name: String,
    pub question: String,
    pub tools: Vec<ToolName>,
    pub budget_tokens: u32,
    pub deadline_ms: u64,
    /// The coin this shift analyses, when it analyses one. Empty for a
    /// cross-coin or account-level question.
    pub coin: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkerMemo {
    pub name: String,
    pub findings: String,
    pub numbers: HashMap<String, f64>,
    pub confidence: f64,
    pub missing: bool,
    pub tokens: u64,
    pub cost: Decimal,
    /// The coin this memo's numbers describe, when it describes one. The
    /// quorum needs this to tell "this coin has no evidence" apart from
    /// "no coin was sensed this cycle".
    pub coin: String,
}

const PROMPT_KEYS: [&str; 12] = [
    "trend",
    "setup",
    "range_pos_1h",
    "funding_sign",
    "oi_delta_sign",
    "news_sentiment",
    "mentions",
    "reclaim",
    "lower_lows",
    "samples",
    "mean_brier",
    "calibration_ok",
];

impl WorkerMemo {
    pub fn ok(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            confidence: 1.0,
            ..Default::default()
        }
    }

    /// One deterministic line for the Queen's prompt. The tool scalars
    /// (EMA, RSI, ATR, raw funding) stay in `findings`; the channel keys are
    /// shown here so the model can see the vote without reading prose.
    #[must_use]
    pub fn prompt_line(&self) -> String {
        let findings = prompt_findings(&self.findings);
        let status = if self.missing { " [missing]" } else { "" };
        let meta = if self.name == "self-review" {
            " [META: not a trade channel]"
        } else if self.name == "positioning" {
            " [META: telemetry, not a vote]"
        } else {
            ""
        };
        let numbers = PROMPT_KEYS
            .iter()
            .filter_map(|key| self.numbers.get(*key).map(|value| format!("{key}={value}")))
            .collect::<Vec<_>>();
        let numbers = if numbers.is_empty() {
            String::new()
        } else {
            format!(" [{}]", numbers.join(", "))
        };
        let coin = if self.coin.is_empty() {
            String::new()
        } else {
            format!(" [{}]", self.coin)
        };
        format!(
            "- {}{}{}{} (confidence {:.3}){}: {}\n",
            self.name, coin, status, meta, self.confidence, numbers, findings
        )
    }
}

/// A worker's prose is evidence, not a transcript. One wall of text must not
/// push the other channels out of the prompt budget.
pub const MAX_FINDINGS_PROMPT_CHARS: usize = 400;

fn prompt_findings(findings: &str) -> String {
    if findings.chars().count() <= MAX_FINDINGS_PROMPT_CHARS {
        return findings.to_string();
    }
    let mut truncated: String = findings.chars().take(MAX_FINDINGS_PROMPT_CHARS).collect();
    truncated.push('…');
    truncated
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WorkerError {
    #[error("worker_cap")]
    WorkerCap,
}

/// Bounded worker pool. `AGENT_WORKERS_MAX` permits.
pub struct WorkerPool {
    semaphore: Arc<Semaphore>,
}

impl WorkerPool {
    pub fn new(max: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max.max(1))),
        }
    }
}

/// Run one ephemeral worker under the pool and a deadline. A timeout is a
/// missing memo, not an error and not a blocked decision.
pub async fn spawn_worker<F>(
    spec: &WorkerSpec,
    pool: &WorkerPool,
    run: F,
) -> Result<WorkerMemo, WorkerError>
where
    F: Future<Output = WorkerMemo>,
{
    let permit = pool
        .semaphore
        .clone()
        .try_acquire_owned()
        .map_err(|_| WorkerError::WorkerCap)?;

    let deadline = Duration::from_millis(if spec.deadline_ms == 0 {
        crate::config::WORKER_DEADLINE_MS
    } else {
        spec.deadline_ms
    });

    let result = tokio::time::timeout(deadline, run).await;
    drop(permit);

    Ok(if let Ok(mut memo) = result {
        memo.name.clone_from(&spec.name);
        if memo.coin.is_empty() {
            memo.coin.clone_from(&spec.coin);
        }
        memo
    } else {
        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            worker = %spec.name,
            coin = %spec.coin,
            deadline = ?deadline,
            "worker missed its deadline"
        );
        WorkerMemo {
            name: spec.name.clone(),
            findings: "deadline".into(),
            numbers: HashMap::new(),
            confidence: 0.0,
            missing: true,
            coin: spec.coin.clone(),
            ..Default::default()
        }
    })
}

/// The Queen's worker commissioning hook. `spawn_worker` is callable from the
/// tool loop only when a service is present.
#[async_trait]
pub trait WorkerService: Send + Sync {
    async fn spawn(&self, spec: WorkerSpec, ctx: &ToolCtx<'_>) -> WorkerMemo;
}

/// `ChatTransport` behind an `Arc`, so one model client serves the Queen and
/// every worker.
pub struct SharedChat(pub Arc<dyn ChatTransport>);

#[async_trait]
impl ChatTransport for SharedChat {
    async fn complete(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[serde_json::Value],
    ) -> Result<crate::agent::brain::ChatResponse, String> {
        self.0.complete(model, messages, tools).await
    }
}

const WORKER_SYSTEM: &str = r#"You are a worker bee. Answer the Queen's one question from the data
you fetch. Read-only: no orders, journal writes, or spawning.
Return {"actions":[],"rationale":"<findings with the numbers you used>","metrics":{...}}.
Put every numeric verdict the question asks for in "metrics"; never omit one."#;

/// A real worker: bounded pool, deadline, restricted tool set, memo output.
pub struct BrainWorkerService {
    pub pool: Arc<WorkerPool>,
    pub chat: Arc<dyn ChatTransport>,
    pub model: String,
    pub max_tokens: u32,
    pub deadline_ms: u64,
    pub spend: Option<Arc<SpendTracker>>,
    pub judge: Option<Arc<dyn Judge>>,
}

impl BrainWorkerService {
    /// One plain completion with no tools, charged to the same spend tracker
    /// the workers use. The playbook reviewer needs a judgement, not a tool
    /// transcript; giving it tools would let it fetch a market the code did
    /// not measure.
    pub async fn complete(&self, system: &str, user: &str) -> Option<String> {
        let mut brain = ChatToolBrain::new(SharedChat(self.chat.clone()), Vec::new());
        if let Some(spend) = self.spend.clone() {
            brain = brain.with_spend(spend);
        }
        let session = Session {
            model: self.model.clone(),
            system: system.to_string(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: Some(user.to_string()),
                ..Default::default()
            }],
        };
        brain.complete(&session).await
    }
}

#[async_trait]
impl WorkerService for BrainWorkerService {
    async fn spawn(&self, mut spec: WorkerSpec, ctx: &ToolCtx<'_>) -> WorkerMemo {
        if spec.budget_tokens == 0 {
            spec.budget_tokens = self.max_tokens;
        }
        if spec.deadline_ms == 0 {
            spec.deadline_ms = self.deadline_ms;
        }

        tracing::debug!(
            target: crate::agent::brain::BRAIN_LOG_TARGET,
            worker = %spec.name,
            coin = %spec.coin,
            tools = ?spec.tools,
            budget_tokens = spec.budget_tokens,
            deadline_ms = spec.deadline_ms,
            question = %crate::redact::redact(&spec.question),
            "worker start"
        );

        let pool = self.pool.clone();
        let chat = self.chat.clone();
        let model = self.model.clone();
        let spend = self.spend.clone();
        let judge = self.judge.clone();
        let run_spec = spec.clone();

        if let Ok(memo) = spawn_worker(&spec, &pool, async move {
            let (spent_before, tokens_before) = spend
                .as_ref()
                .map_or((Decimal::ZERO, 0), |s| (s.spent(), s.tokens()));
            let mut brain = ChatToolBrain::new(SharedChat(chat), run_spec.tools.clone());
            if let Some(spend) = spend.clone() {
                brain = brain.with_spend(spend);
            }
            let mut session = Session {
                model,
                system: WORKER_SYSTEM.to_string(),
                messages: vec![ChatMessage {
                    role: "user".into(),
                    content: Some(run_spec.question.clone()),
                    ..Default::default()
                }],
            };
            let worker_ctx = ctx.as_worker();
            let decision = brain
                .run(
                    &mut session,
                    Budget {
                        steps: (run_spec.budget_tokens / 512).clamp(1, 6),
                    },
                    &worker_ctx,
                )
                .await;

            let confidence = match &judge {
                Some(judge) => judge
                    .noul(
                        &decision.rationale,
                        "Is this finding well-supported by the data the worker fetched, with concrete numbers?",
                    )
                    .await
                    .map_or(0.5, |outcome| outcome.p),
                None => 0.5,
            };
            let numbers = memo_numbers(&session);
            let tokens = spend
                .as_ref()
                .map_or(0, |s| s.tokens().saturating_sub(tokens_before));
            let cost = spend
                .as_ref()
                .map_or(Decimal::ZERO, |s| spend_delta(s.spent(), spent_before));

            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                worker = %run_spec.name,
                coin = %run_spec.coin,
                confidence,
                numbers = ?numbers,
                tokens,
                cost = %cost,
                findings = %crate::redact::redact(&decision.rationale),
                "worker memo"
            );

            WorkerMemo {
                name: run_spec.name.clone(),
                findings: decision.rationale,
                numbers,
                confidence,
                missing: false,
                tokens,
                cost,
                coin: run_spec.coin.clone(),
            }
        })
        .await
        {
            memo
        } else {
            tracing::debug!(
                target: crate::agent::brain::BRAIN_LOG_TARGET,
                worker = %spec.name,
                coin = %spec.coin,
                "worker refused: pool exhausted"
            );
            WorkerMemo {
                name: spec.name,
                findings: "worker_cap".into(),
                missing: true,
                coin: spec.coin.clone(),
                ..Default::default()
            }
        }
    }
}

/// Spend delta that survives the tracker's UTC-midnight roll.
fn spend_delta(after: Decimal, before: Decimal) -> Decimal {
    after
        .checked_sub(before)
        .unwrap_or(Decimal::ZERO)
        .max(Decimal::ZERO)
}

/// Scalar numbers the worker's tools returned, for the memo's `numbers`.
/// Accepts numeric strings because the `indicators` tool emits `"123.4"`.
/// Scalar values from the worker's final `metrics` object. The channel
/// contract lives there; tool-output scalars are handled by `collect_numbers`.
fn collect_metrics(session: &Session) -> HashMap<String, f64> {
    let Some(content) = session
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .and_then(|m| m.content.as_deref())
    else {
        return HashMap::new();
    };
    let Some(json) = crate::agent::brain::extract_json(content) else {
        return HashMap::new();
    };
    let Ok(Value::Object(mut object)) = serde_json::from_str::<Value>(json) else {
        return HashMap::new();
    };
    let Some(Value::Object(metrics)) = object.remove("metrics") else {
        return HashMap::new();
    };
    metrics
        .into_iter()
        .filter_map(|(key, value)| value.as_f64().map(|n| (key, n)))
        .collect()
}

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

fn collect_numbers(session: &Session) -> HashMap<String, f64> {
    let mut numbers = HashMap::new();
    for message in &session.messages {
        if message.role != "tool" {
            continue;
        }
        let Some(content) = &message.content else {
            continue;
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        for (key, value) in map {
            let parsed = match value {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.parse::<f64>().ok(),
                _ => None,
            };
            if let Some(n) = parsed {
                numbers.insert(key, n);
            }
        }
    }
    numbers
}

/// Announce a worker before it runs, so the dashboard's staff card is live
/// for both Queen-commissioned and channel fan-out workers.
pub fn announce_spawn(ctx: &ToolCtx<'_>, spec: &WorkerSpec) {
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        worker = %spec.name,
        coin = %spec.coin,
        tools = ?spec.tools,
        "worker announced"
    );
    if let Some(bus) = ctx.bus {
        bus.publish(
            "worker_spawned",
            serde_json::json!({
                "name": spec.name,
                "question": crate::redact::redact(&spec.question),
            }),
        );
    }
}

/// Persist and broadcast the attempt and its memo. Every worker path goes
/// through here; the dashboard reads the staff from the DB and these events.
pub fn record_memo(ctx: &ToolCtx<'_>, spec: &WorkerSpec, memo: &WorkerMemo) -> Option<i64> {
    let question = crate::redact::redact(&spec.question);
    let findings = crate::redact::redact(&memo.findings);
    tracing::debug!(
        target: crate::agent::brain::BRAIN_LOG_TARGET,
        worker = %memo.name,
        coin = %memo.coin,
        missing = memo.missing,
        confidence = memo.confidence,
        tokens = memo.tokens,
        cost = %memo.cost,
        findings = %findings,
        "worker memo recorded"
    );
    if let Some(bus) = ctx.bus {
        bus.publish(
            "worker_memo",
            serde_json::json!({
                "name": memo.name,
                "findings": findings,
                "confidence": memo.confidence,
                "missing": memo.missing,
            }),
        );
    }
    let worker = ctx
        .memory
        .record_worker(&WorkerRecord {
            name: spec.name.clone(),
            question,
            tokens: i64::try_from(memo.tokens).unwrap_or(i64::MAX),
            cost: memo.cost.to_string(),
            outcome: if memo.missing { "missing" } else { "ok" }.into(),
            memo_id: None,
            coin: spec.coin.clone(),
        })
        .ok()?;
    let memo_id = ctx
        .memory
        .put_memo(worker, &findings, &findings, memo.confidence)
        .ok()?;
    if let Some(archive) = ctx.archive {
        archive.write_json(
            &format!("workers/memo-{memo_id}.json"),
            &serde_json::to_value(memo).unwrap_or_default(),
        );
    }
    Some(memo_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_metrics_reads_final_json_metrics() {
        let session = Session {
            messages: vec![ChatMessage {
                role: "assistant".into(),
                content: Some(
                    r#"{"actions":[],"rationale":"x","metrics":{"trend":1,"funding_sign":-1}}"#
                        .into(),
                ),
                ..Default::default()
            }],
            ..Default::default()
        };

        let metrics = collect_metrics(&session);

        assert!((metrics["trend"] - 1.0).abs() < 1e-9);
        assert!((metrics["funding_sign"] + 1.0).abs() < 1e-9);
    }

    #[test]
    fn collect_numbers_reads_scalar_tool_outputs() {
        let session = Session {
            messages: vec![
                ChatMessage {
                    role: "tool".into(),
                    content: Some(
                        r#"{"sma20":"123.4","rsi14":45,"ok":true,"nested":{"x":1}}"#.into(),
                    ),
                    ..Default::default()
                },
                ChatMessage {
                    role: "user".into(),
                    content: Some("ignore me".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let numbers = collect_numbers(&session);
        assert!((numbers["sma20"] - 123.4).abs() < 1e-9);
        assert!((numbers["rsi14"] - 45.0).abs() < 1e-9);
        assert!(!numbers.contains_key("ok"));
        assert!(!numbers.contains_key("nested"));
    }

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
                        r#"{"actions":[],"rationale":"x","metrics":{"mentions":0,"trend":1}}"#
                            .into(),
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

    #[test]
    fn spend_delta_never_goes_negative() {
        assert_eq!(
            spend_delta(Decimal::from(5), Decimal::from(10)),
            Decimal::ZERO
        );
        assert_eq!(
            spend_delta(Decimal::new(15, 2), Decimal::new(5, 2)),
            Decimal::new(10, 2)
        );
    }
}
