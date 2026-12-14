use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::agent::tools::{ToolCtx, ToolName, call_named};
use crate::agent::types::{Coverage, QueenDecision};
use crate::archive::Archive;
use crate::config::ReasoningEffort;

/// The log target every brain event carries.
///
/// Brain output is the most useful thing to see when a decision looks wrong,
/// and also the largest and most sensitive thing the engine produces. All of
/// it is therefore `debug` only and shares one target, so an operator can turn
/// on the brain alone with `RUST_LOG=info,autobees::brain=debug` without
/// opening the transport stack's per-frame tracing.
pub const BRAIN_LOG_TARGET: &str = "autobees::brain";

/// JSON rendered for a debug field, with `KEY=value` secrets scrubbed the same
/// way the journal and archive scrub them.
fn redacted_json(value: &Value) -> String {
    crate::redact::redact(&serde_json::to_string(value).unwrap_or_default())
}

#[derive(Debug, Clone)]
pub struct Budget {
    pub steps: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    pub model: String,
    pub system: String,
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatMessage {
    pub role: String,
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ChatResponse {
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
}

#[async_trait]
pub trait ChatTransport: Send + Sync {
    async fn complete(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<ChatResponse, String>;
}

/// A `ChatTransport` behind an `Arc`, so one model client serves the Queen and
/// the playbook reviewer without cloning the HTTP client.
pub struct SharedChat(pub Arc<dyn ChatTransport>);

#[async_trait]
impl ChatTransport for SharedChat {
    async fn complete(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<ChatResponse, String> {
        self.0.complete(model, messages, tools).await
    }
}

/// OpenAI-compatible chat client (Ollama, OpenRouter, OpenCode, local).
pub struct HttpChat {
    client: reqwest::Client,
    base: String,
    api_key: Option<String>,
    timeout: std::time::Duration,
    trace: Option<Arc<Archive>>,
    reasoning_effort: ReasoningEffort,
    temperature: Option<f64>,
    /// The most output tokens one step may return. `None` leaves the field out.
    max_output_tokens: Option<u32>,
    /// How many extra attempts a transient failure gets. One by default.
    retries: u32,
}

impl HttpChat {
    pub fn new(base: impl Into<String>, api_key: Option<String>, timeout_ms: u64) -> Self {
        Self {
            client: reqwest::Client::new(),
            base: base.into(),
            api_key,
            timeout: std::time::Duration::from_millis(timeout_ms.max(100)),
            trace: None,
            reasoning_effort: ReasoningEffort::default(),
            temperature: None,
            max_output_tokens: None,
            retries: 1,
        }
    }

    /// Set how many extra attempts a transient failure gets. `0` disables
    /// retries; tests use it to pin a single attempt.
    #[must_use]
    pub fn with_retries(mut self, retries: u32) -> Self {
        self.retries = retries;
        self
    }

    #[must_use]
    pub fn with_trace(mut self, archive: Arc<Archive>) -> Self {
        self.trace = Some(archive);
        self
    }

    /// Set how much reasoning the model may spend on each call.
    ///
    /// This rides on the request rather than the model name, so switching
    /// levels never changes which model answers.
    #[must_use]
    pub fn with_reasoning_effort(mut self, effort: ReasoningEffort) -> Self {
        self.reasoning_effort = effort;
        self
    }

    /// Set the sampling temperature every deep-model call carries.
    ///
    /// Low values keep the same market read from drifting into a different
    /// decision on the next cycle. A client built without this leaves the
    /// field out, so the provider applies the model's own default.
    #[must_use]
    pub fn with_temperature(mut self, temperature: f64) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Cap one step's output. `0` leaves the field off the request, so the
    /// provider applies its own default.
    #[must_use]
    pub fn with_max_output_tokens(mut self, max_tokens: u32) -> Self {
        self.max_output_tokens = (max_tokens > 0).then_some(max_tokens);
        self
    }
}

#[async_trait]
impl ChatTransport for HttpChat {
    async fn complete(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<ChatResponse, String> {
        let wire: Vec<Value> = messages.iter().map(message_json).collect();
        let mut body = serde_json::json!({ "model": model, "messages": wire });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
            body["tool_choice"] = Value::String("auto".into());
        }
        // The reasoning knob is a request field, not a model name. Leaving it
        // out lets the provider apply the model's own default, which is the
        // behaviour of an engine that never set the knob.
        if let Some(effort) = self.reasoning_effort.wire_value() {
            body["reasoning_effort"] = Value::String(effort.into());
        }
        if let Some(temperature) = self.temperature {
            body["temperature"] = serde_json::json!(temperature);
        }
        if let Some(max_tokens) = self.max_output_tokens {
            body["max_tokens"] = serde_json::json!(max_tokens);
        }

        // Retry only what is safe to retry: a transient status or a refused
        // connection. A read timeout may already have been billed by the
        // provider, so it returns to the cycle as a hold instead of paying
        // twice for the same failure.
        let mut attempt = 0u32;
        let resp = loop {
            let mut request = self
                .client
                .post(format!(
                    "{}/chat/completions",
                    self.base.trim_end_matches('/')
                ))
                .timeout(self.timeout)
                .json(&body);
            if let Some(key) = &self.api_key {
                request = request.bearer_auth(key);
            }
            tracing::debug!(
                target: BRAIN_LOG_TARGET,
                model,
                attempt,
                messages = wire.len(),
                tools = tools.len(),
                body = %redacted_json(&body),
                "brain request"
            );
            match request.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if retryable_status(status) && attempt < self.retries {
                        attempt += 1;
                        tracing::debug!(
                            target: BRAIN_LOG_TARGET,
                            model,
                            attempt,
                            status = status.as_u16(),
                            "brain retrying after a transient status"
                        );
                        tokio::time::sleep(RETRY_BACKOFF).await;
                        continue;
                    }
                    break resp;
                }
                Err(err) if retryable_error(&err) && attempt < self.retries => {
                    attempt += 1;
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model,
                        attempt,
                        error = %err,
                        "brain retrying after a refused connection"
                    );
                    tokio::time::sleep(RETRY_BACKOFF).await;
                }
                Err(err) => {
                    let described = describe_error(&err, self.timeout);
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model,
                        error = %described,
                        "brain transport failed"
                    );
                    return Err(described);
                }
            }
        };
        let status = resp.status();
        if !status.is_success() {
            let detail: String = resp
                .text()
                .await
                .unwrap_or_default()
                .chars()
                .take(600)
                .collect();
            tracing::debug!(
                target: BRAIN_LOG_TARGET,
                model,
                status = %status,
                body = %crate::redact::redact(&detail),
                "brain returned an error status"
            );
            return Err(format!("chat status {status}: {detail}"));
        }
        let value: Value = match resp.json().await {
            Ok(value) => value,
            Err(err) => {
                tracing::debug!(
                    target: BRAIN_LOG_TARGET,
                    model,
                    error = %err,
                    "brain response was not valid JSON"
                );
                return Err(err.to_string());
            }
        };
        let message = &value["choices"][0]["message"];

        let content = message["content"].as_str().map(ToString::to_string);
        let tool_calls: Vec<ToolCall> = message["tool_calls"]
            .as_array()
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|call| {
                        Some(ToolCall {
                            id: call["id"].as_str()?.to_string(),
                            name: call["function"]["name"].as_str()?.to_string(),
                            arguments: serde_json::from_str(
                                call["function"]["arguments"].as_str().unwrap_or("{}"),
                            )
                            .unwrap_or(Value::Null),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(archive) = &self.trace {
            // The trace records what the request carried. A level that was
            // left out is not a missing value: it means the provider applied
            // the model's own default, and the trace must say so rather than
            // leave a null that reads as "unset".
            let mut trace = serde_json::json!({
                "model": model,
                "messages": wire,
                "response": {
                    "content": content,
                    "tool_calls": tool_calls.iter().map(|call| serde_json::json!({
                        "id": call.id,
                        "name": call.name,
                        "arguments": call.arguments,
                    })).collect::<Vec<_>>(),
                }
            });
            trace["reasoning_effort"] = match self.reasoning_effort.wire_value() {
                Some(value) => Value::String(value.into()),
                None => Value::String("provider default".into()),
            };
            trace["temperature"] = match self.temperature {
                Some(value) => serde_json::json!(value),
                None => Value::String("provider default".into()),
            };
            archive.write_json(
                &format!(
                    "traces/{}.json",
                    chrono::Utc::now().format("%Y%m%d-%H%M%S-%6f")
                ),
                &trace,
            );
        }

        let usage = Usage {
            input_tokens: value["usage"]["prompt_tokens"]
                .as_u64()
                .or_else(|| value["usage"]["input_tokens"].as_u64())
                .unwrap_or(0),
            output_tokens: value["usage"]["completion_tokens"]
                .as_u64()
                .or_else(|| value["usage"]["output_tokens"].as_u64())
                .unwrap_or(0),
        };

        tracing::debug!(
            target: BRAIN_LOG_TARGET,
            model,
            status = %status,
            input_tokens = usage.input_tokens,
            output_tokens = usage.output_tokens,
            tool_calls = tool_calls.len(),
            response = %redacted_json(&value),
            "brain response"
        );

        Ok(ChatResponse {
            content,
            tool_calls,
            usage,
        })
    }
}

const RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_millis(300);

/// Statuses a second attempt can plausibly fix: rate limiting and provider
/// faults. A 4xx is the request's fault and is returned on the first try.
fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504)
}

/// A refused connection is safe to retry: the request never reached the
/// provider, so no turn was billed. A read timeout is not: the provider may
/// have generated (and charged for) the turn already.
fn retryable_error(err: &reqwest::Error) -> bool {
    err.is_connect()
}

/// The same strings the single-attempt client produced, so the loop's
/// engine-hold classification (`TRANSPORT_PREFIX`) is unchanged.
fn describe_error(err: &reqwest::Error, timeout: std::time::Duration) -> String {
    if err.is_timeout() {
        format!("request timeout after {}ms", timeout.as_millis())
    } else if err.is_connect() {
        format!("connect error: {err}")
    } else {
        err.to_string()
    }
}

fn message_json(message: &ChatMessage) -> Value {
    let mut value = serde_json::json!({ "role": message.role });
    if let Some(content) = &message.content {
        value["content"] = serde_json::json!(content);
    }
    if !message.tool_calls.is_empty() {
        value["tool_calls"] = serde_json::json!(
            message
                .tool_calls
                .iter()
                .map(|call| serde_json::json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments.to_string(),
                    }
                }))
                .collect::<Vec<_>>()
        );
    }
    if let Some(id) = &message.tool_call_id {
        value["tool_call_id"] = serde_json::json!(id);
    }
    value
}

pub const WAKE: &str = "Wake. Inspect the market with your tools, then return the final JSON decision. \
No edge: return actions: [] and say why.";

const FINAL_NUDGE: &str =
    "You have reached the step budget. Return ONLY the final JSON decision now. Do not call tools.";

const REPAIR_NUDGE: &str = "Previous reply was not valid JSON. Return ONLY one JSON object matching the \
     decision schema, no prose or markdown. Close every action object with `}` and add no \
     trailing commas.";

/// How many of the most recent tool batches stay verbatim. The final decision
/// needs the evidence it just fetched; older batches are re-sent on every step
/// and are the largest repeated block in the request.
const KEEP_TOOL_BATCHES: usize = 2;
/// Characters kept from a compacted tool result: enough for a headline, the
/// last scalar, or the newest bar of a series. Half comes from each end, and
/// the seam marker adds one character to the preview.
const COMPACT_PREVIEW_CHARS: usize = 400;

/// The newest `market` result for each `(coin, tf)` stays verbatim for the
/// whole turn, however many batches back it landed.
///
/// `KEEP_TOOL_BATCHES` counts assistant messages carrying tool calls, and the
/// model calls one tool per step, so "two batches" is two results. On
/// 2026-11-23T18:19 that meant the 1m candle array (10.6 KB) was a 400-char
/// preview two calls after it arrived, while the 620-char `indicators` result
/// beside it survived: the Queen kept the small payload and lost the series.
/// It then burned 3,896 output tokens repeating "we could request with n=50…"
/// because 50 bars cannot be recovered from a truncated preview, and finished
/// by asserting a 1m EMA cross it had no data to check. A candle series is not
/// re-fetchable evidence in this loop; it is the evidence.
fn protected_series(messages: &[ChatMessage]) -> std::collections::HashSet<usize> {
    use std::collections::HashMap;

    /// How many whole series a turn may carry at once. The playbook reads a
    /// 1m and a 5m chart per card, so this covers three coins in full; past
    /// that the oldest goes back to a preview rather than sending every array
    /// the model ever fetched on every remaining step.
    const KEEP_SERIES: usize = 6;

    let mut calls: HashMap<&str, (String, Option<String>, Option<String>)> = HashMap::new();
    for message in messages {
        for call in &message.tool_calls {
            calls.insert(
                call.id.as_str(),
                (
                    call.name.clone(),
                    call.arguments
                        .get("coin")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    call.arguments
                        .get("tf")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                ),
            );
        }
    }

    // Later messages overwrite earlier ones, so each key keeps its newest
    // result; everything the model read before that is fair to compact.
    let mut newest: HashMap<(String, Option<String>), usize> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        let Some(id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some((name, coin, tf)) = calls.get(id) else {
            continue;
        };
        if name != ToolName::Market.as_str() {
            continue;
        }
        let Some(coin) = coin.clone() else {
            continue;
        };
        newest.insert((coin, tf.clone()), index);
    }
    let mut kept: Vec<usize> = newest.into_values().collect();
    kept.sort_unstable_by(|a, b| b.cmp(a));
    kept.truncate(KEEP_SERIES);
    kept.into_iter().collect()
}

/// Bound the tool history sent to the model without breaking the
/// assistant/tool pairing. Every message keeps its order and every
/// `tool_call_id` keeps its result; only the body of a result older than the
/// last [`KEEP_TOOL_BATCHES`] batches becomes a preview — except the newest
/// candle series per coin and timeframe (see [`protected_series`]), which stays
/// whole. The preview is field-preserving, not a character window: see
/// [`compact_preview`]. The full result stays on `session.messages`, so parsing
/// and metric extraction still read it.
fn compact_tool_history(messages: &[ChatMessage], keep_batches: usize) -> Vec<ChatMessage> {
    let mut cutoff = 0usize;
    let mut seen = 0usize;
    for (index, message) in messages.iter().enumerate().rev() {
        if message.role == "assistant" && !message.tool_calls.is_empty() {
            seen += 1;
            if seen == keep_batches {
                cutoff = index;
                break;
            }
        }
    }
    let protected = protected_series(messages);
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            if index >= cutoff || message.role != "tool" || protected.contains(&index) {
                return message.clone();
            }
            let Some(body) = message.content.as_deref() else {
                return message.clone();
            };
            if body.chars().count() <= COMPACT_PREVIEW_CHARS {
                return message.clone();
            }
            let mut compacted = message.clone();
            compacted.content = Some(
                serde_json::json!({
                    "compacted": true,
                    "chars": body.chars().count(),
                    "preview": compact_preview(body),
                })
                .to_string(),
            );
            compacted
        })
        .collect()
}

/// Elements kept from each end of an array in a preview.
const PREVIEW_ARRAY_ENDS: usize = 2;
/// Characters kept from a string value in a preview.
const PREVIEW_STRING_CHARS: usize = 160;
/// How deep a preview recurses before eliding.
const PREVIEW_DEPTH: usize = 6;
/// The largest preview a semantic compaction may produce. Past this the body
/// is not a reading with arrays, it is bulk, and the head/tail window is used.
const PREVIEW_MAX_CHARS: usize = 1_200;

/// A preview that keeps every field of a JSON result and drops only the bulk.
///
/// A character window is positional: the fields that survive are whichever
/// happen to sit at the two ends, and a reading in the middle of a 700-char
/// payload is destroyed even though the payload is small. On 2026-11-23 the
/// `indicators` result was cut inside `ema_cross_age_bars`, so the entry
/// trigger was unreadable for every call older than the last batch.
///
/// A JSON body is therefore compacted structurally: every scalar leaf is kept,
/// arrays keep their first and last [`PREVIEW_ARRAY_ENDS`] elements with the
/// count that was elided, and long strings are truncated. A non-JSON body (or
/// one that is still too large) falls back to the head/tail window.
fn compact_preview(body: &str) -> Value {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        let compacted = compact_value(&value, 0);
        let fits = serde_json::to_string(&compacted)
            .is_ok_and(|text| text.chars().count() <= PREVIEW_MAX_CHARS);
        if fits {
            return compacted;
        }
    }
    let count = body.chars().count();
    let half = COMPACT_PREVIEW_CHARS / 2;
    let mut preview: String = body.chars().take(half).collect();
    preview.push('…');
    preview.extend(body.chars().skip(count.saturating_sub(half)));
    Value::String(preview)
}

/// The first [`REPEAT_WINDOW_WORDS`]-word window that appears at least
/// [`REPEAT_MIN_COUNT`] times, lowercased and stripped of punctuation.
///
/// On 2026-11-23 a turn spent 3,896 output tokens repeating "we could request
/// with n=50" before asserting a cross it had no bars to check. The tooling
/// that caused that loop is fixed; this is the backstop for the next one.
#[must_use]
pub fn repeated_phrase(content: &str) -> Option<String> {
    let words: Vec<String> = content
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|word| !word.is_empty())
        .collect();
    if words.len() < REPEAT_WINDOW_WORDS * REPEAT_MIN_COUNT {
        return None;
    }
    let mut counts: std::collections::HashMap<&[String], usize> = std::collections::HashMap::new();
    for window in words.windows(REPEAT_WINDOW_WORDS) {
        let count = counts.entry(window).or_insert(0);
        *count += 1;
        if *count >= REPEAT_MIN_COUNT {
            return Some(window.join(" "));
        }
    }
    None
}

/// Keep scalar leaves, elide array middles, truncate long strings.
fn compact_value(value: &Value, depth: usize) -> Value {
    match value {
        Value::Object(map) => {
            if depth >= PREVIEW_DEPTH {
                return Value::String("…".into());
            }
            Value::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), compact_value(value, depth + 1)))
                    .collect(),
            )
        }
        Value::Array(items) => {
            if items.len() <= PREVIEW_ARRAY_ENDS * 2 {
                return Value::Array(
                    items
                        .iter()
                        .map(|item| compact_value(item, depth + 1))
                        .collect(),
                );
            }
            let head: Vec<Value> = items
                .iter()
                .take(PREVIEW_ARRAY_ENDS)
                .map(|item| compact_value(item, depth + 1))
                .collect();
            let tail: Vec<Value> = items
                .iter()
                .skip(items.len() - PREVIEW_ARRAY_ENDS)
                .map(|item| compact_value(item, depth + 1))
                .collect();
            serde_json::json!({ "elided": items.len(), "head": head, "tail": tail })
        }
        Value::String(text) if text.chars().count() > PREVIEW_STRING_CHARS => {
            let mut truncated: String = text.chars().take(PREVIEW_STRING_CHARS).collect();
            truncated.push('…');
            Value::String(truncated)
        }
        other => other.clone(),
    }
}

/// The prefix every transport failure carries. The loop classifies a hold as
/// an engine hold by this string, so it is defined once.
pub const TRANSPORT_PREFIX: &str = "transport failure:";
/// The hold returned when the daily spend cap refuses the turn.
pub const DAILY_CAP_HOLD: &str = "daily cap";
/// The hold returned when one step's reply repeats itself. A model that
/// restates the same plan is not deciding; the turn ends instead of paying for
/// the remaining steps.
pub const DEGENERATE_HOLD: &str = "degenerate repetition";

/// Words in the window a repetition check compares, and how many times the
/// same window must appear before the reply is treated as degenerate. Ten
/// words is long enough that JSON keys and short refrains do not trip it.
const REPEAT_WINDOW_WORDS: usize = 10;
const REPEAT_MIN_COUNT: usize = 3;
/// The hold returned when a brain's own token ceiling refuses the next request.
/// A caller that needs a judgement, not a reply, treats this as "no answer".
pub const TOKEN_BUDGET_HOLD: &str = "token budget";

/// The Queen's multi-step tool loop over an OpenAI-compatible endpoint.
pub struct ChatToolBrain<T: ChatTransport> {
    transport: T,
    tools: Vec<ToolName>,
    definitions: Vec<Value>,
    spend: Option<Arc<crate::agent::spend::SpendTracker>>,
    /// Tokens this brain's own requests used, input plus output. Every
    /// concurrent brain reports only its own; the shared tracker reports the
    /// sum of all of them.
    used_tokens: AtomicU64,
    /// Set only when a run stopped at the ceiling, so a caller can tell "no
    /// answer" from a judgement that happens to end over budget.
    budget_stopped: AtomicBool,
    used_cost: Mutex<Decimal>,
    /// A hard ceiling on `used_tokens`. `None` means no ceiling.
    token_budget: Option<u64>,
    /// The distinct coins the last turn asked a tool about. Reset at the
    /// start of every turn and read after it; the model never sets it. The
    /// board count is the loop's, not the brain's.
    coverage: Mutex<Coverage>,
}

impl<T: ChatTransport> ChatToolBrain<T> {
    pub fn new(transport: T, tools: Vec<ToolName>) -> Self {
        let definitions = crate::agent::tools::definitions(&tools);
        Self {
            transport,
            tools,
            definitions,
            spend: None,
            used_tokens: AtomicU64::new(0),
            budget_stopped: AtomicBool::new(false),
            used_cost: Mutex::new(Decimal::ZERO),
            token_budget: None,
            coverage: Mutex::new(Coverage::default()),
        }
    }

    #[must_use]
    pub fn with_spend(mut self, spend: Arc<crate::agent::spend::SpendTracker>) -> Self {
        self.spend = Some(spend);
        self
    }

    /// Refuse the request after this many tokens have been used. `0` disables
    /// the ceiling rather than blocking the first request.
    #[must_use]
    pub fn with_token_budget(mut self, tokens: u64) -> Self {
        self.token_budget = (tokens > 0).then_some(tokens);
        self
    }

    /// Tokens this brain's own requests used, input plus output.
    #[must_use]
    pub fn used_tokens(&self) -> u64 {
        self.used_tokens.load(Ordering::Relaxed)
    }

    /// True when the last run stopped because the ceiling was reached. The
    /// decision then carries `TOKEN_BUDGET_HOLD` and is not an answer.
    #[must_use]
    pub fn stopped_by_budget(&self) -> bool {
        self.budget_stopped.load(Ordering::Relaxed)
    }

    /// What those tokens cost, when a spend tracker priced them.
    #[must_use]
    pub fn used_cost(&self) -> Decimal {
        *self
            .used_cost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Count one reply against this brain alone, and add what it cost. A brain
    /// with no tracker still counts its tokens; the cost is then unknown.
    fn note_usage(&self, usage: Usage, cost: Decimal) {
        self.used_tokens.fetch_add(
            usage.input_tokens.saturating_add(usage.output_tokens),
            Ordering::Relaxed,
        );
        *self
            .used_cost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += cost;
    }

    /// Checked before every request, so no repair turn slips past the ceiling.
    fn over_budget(&self) -> bool {
        self.token_budget
            .is_some_and(|cap| self.used_tokens() >= cap)
    }

    /// The serialized tool schemas' approximate token cost.
    pub fn tool_tokens(&self) -> usize {
        self.definitions
            .iter()
            .map(|tool| serde_json::to_string(tool).map_or(0, |s| s.len()))
            .sum::<usize>()
            / 4
    }

    /// One plain completion with no tools, charged like a normal turn.
    /// Used by the playbook proposer, which needs prose rather than a decision.
    pub async fn complete(&self, session: &Session) -> Option<String> {
        let mut wire = Vec::with_capacity(session.messages.len() + 1);
        wire.push(ChatMessage {
            role: "system".into(),
            content: Some(session.system.clone()),
            ..Default::default()
        });
        wire.extend(session.messages.iter().cloned());
        tracing::debug!(
            target: BRAIN_LOG_TARGET,
            model = %session.model,
            messages = wire.len(),
            system_chars = session.system.chars().count(),
            prompt = %crate::redact::redact(
                &serde_json::to_string(&wire.iter().map(message_json).collect::<Vec<_>>())
                    .unwrap_or_default()
            ),
            "brain plain completion request"
        );
        let response = match self.transport.complete(&session.model, &wire, &[]).await {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    target: BRAIN_LOG_TARGET,
                    model = %session.model,
                    error = %err,
                    "brain plain completion failed"
                );
                return None;
            }
        };
        if let Some(spend) = &self.spend {
            let charged = spend.charge(response.usage.input_tokens, response.usage.output_tokens);
            self.note_usage(response.usage, charged);
        } else {
            self.note_usage(response.usage, Decimal::ZERO);
        }
        tracing::debug!(
            target: BRAIN_LOG_TARGET,
            model = %session.model,
            input_tokens = response.usage.input_tokens,
            output_tokens = response.usage.output_tokens,
            content = response.content.as_deref().unwrap_or(""),
            "brain plain completion response"
        );
        response.content
    }

    /// The coins the last turn asked a tool about.
    #[must_use]
    pub fn last_coverage(&self) -> Coverage {
        self.coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Note the coin a tool call is about. The argument is the only place a
    /// coin is named, so the read is the request, not its success: a failed
    /// fetch still means the turn tried to look at that coin.
    fn note_coin(&self, arguments: &Value) {
        let Some(coin) = arguments.get("coin").and_then(Value::as_str) else {
            return;
        };
        self.coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note(coin);
    }

    /// Run until a final JSON decision or the step budget is exhausted.
    /// A model that never concludes holds; it never guesses a trade.
    pub async fn run(
        &self,
        session: &mut Session,
        budget: Budget,
        ctx: &ToolCtx<'_>,
    ) -> QueenDecision {
        // A fresh turn: last turn's coverage must not leak into this one.
        *self
            .coverage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Coverage::default();
        self.run_tracked(session, budget, ctx).await
    }

    async fn run_tracked(
        &self,
        session: &mut Session,
        budget: Budget,
        ctx: &ToolCtx<'_>,
    ) -> QueenDecision {
        for step in 0..budget.steps {
            if self.over_budget() {
                tracing::debug!(
                    target: BRAIN_LOG_TARGET,
                    model = %session.model,
                    step,
                    used_tokens = self.used_tokens(),
                    budget = ?self.token_budget,
                    "brain stopped by its token budget"
                );
                self.budget_stopped.store(true, Ordering::Relaxed);
                return QueenDecision::hold(TOKEN_BUDGET_HOLD);
            }
            let final_step = step + 1 >= budget.steps;
            // The system prompt is session state, not a chat turn: prepend it
            // on every request. A wake turn is added when the caller supplied
            // no user message, so the provider never receives `messages: []`.
            let mut wire = Vec::with_capacity(session.messages.len() + 2);
            wire.push(ChatMessage {
                role: "system".into(),
                content: Some(session.system.clone()),
                ..Default::default()
            });
            if session.messages.is_empty() {
                wire.push(ChatMessage {
                    role: "user".into(),
                    content: Some(WAKE.into()),
                    ..Default::default()
                });
            } else {
                wire.extend(compact_tool_history(&session.messages, KEEP_TOOL_BATCHES));
            }
            if final_step {
                wire.push(ChatMessage {
                    role: "user".into(),
                    content: Some(FINAL_NUDGE.into()),
                    ..Default::default()
                });
            }

            let tools = if final_step {
                &[][..]
            } else {
                self.definitions.as_slice()
            };
            tracing::debug!(
                target: BRAIN_LOG_TARGET,
                model = %session.model,
                step,
                final_step,
                messages = wire.len(),
                tools = tools.len(),
                system_chars = session.system.chars().count(),
                "brain step request"
            );
            let response = match self.transport.complete(&session.model, &wire, tools).await {
                Ok(response) => response,
                Err(err) => {
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model = %session.model,
                        step,
                        error = %err,
                        "brain step transport failure"
                    );
                    return QueenDecision::hold(format!("{TRANSPORT_PREFIX} {err}"));
                }
            };

            tracing::debug!(
                target: BRAIN_LOG_TARGET,
                model = %session.model,
                step,
                input_tokens = response.usage.input_tokens,
                output_tokens = response.usage.output_tokens,
                tool_calls = response.tool_calls.len(),
                content = response.content.as_deref().unwrap_or(""),
                "brain step response"
            );

            if let Some(spend) = &self.spend {
                let charged =
                    spend.charge(response.usage.input_tokens, response.usage.output_tokens);
                self.note_usage(response.usage, charged);
                if spend.remaining() <= Decimal::ZERO {
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model = %session.model,
                        step,
                        "brain stopped by the daily spend cap"
                    );
                    return QueenDecision::hold(DAILY_CAP_HOLD);
                }
            } else {
                self.note_usage(response.usage, Decimal::ZERO);
            }

            // A reply that restates the same plan is a loop, not a decision.
            // Ending the turn is cheaper than the remaining steps and stops
            // the model from acting on a thought it has circled three times.
            if let Some(phrase) = response.content.as_deref().and_then(repeated_phrase) {
                tracing::warn!(
                    target: BRAIN_LOG_TARGET,
                    model = %session.model,
                    step,
                    phrase = %crate::redact::redact(&phrase),
                    "brain reply repeated itself; ending the turn"
                );
                return QueenDecision::hold(DEGENERATE_HOLD);
            }

            if !response.tool_calls.is_empty() {
                session.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: response.content.clone(),
                    tool_calls: response.tool_calls.clone(),
                    tool_call_id: None,
                });
                for call in &response.tool_calls {
                    let allowed = self.tools.is_empty()
                        || self
                            .tools
                            .iter()
                            .any(|t| ToolName::parse(&call.name).is_some_and(|n| n == *t));
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model = %session.model,
                        step,
                        tool = %call.name,
                        tool_call_id = %call.id,
                        allowed,
                        arguments = %redacted_json(&call.arguments),
                        "brain tool call"
                    );
                    let result = if allowed {
                        self.note_coin(&call.arguments);
                        match call_named(&call.name, call.arguments.clone(), ctx).await {
                            Ok(out) => out.0,
                            Err(err) => serde_json::json!({
                                "ok": false,
                                "error": { "code": format!("{:?}", err.code), "message": err.message }
                            }),
                        }
                    } else {
                        serde_json::json!({
                            "ok": false,
                            "error": { "code": "READ_ONLY", "message": "tool not allowed" }
                        })
                    };
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model = %session.model,
                        step,
                        tool = %call.name,
                        result = %redacted_json(&result),
                        "brain tool result"
                    );
                    session.messages.push(ChatMessage {
                        role: "tool".into(),
                        content: Some(result.to_string()),
                        tool_calls: Vec::new(),
                        tool_call_id: Some(call.id.clone()),
                    });
                }
                continue;
            }

            let Some(content) = response.content else {
                tracing::debug!(
                    target: BRAIN_LOG_TARGET,
                    model = %session.model,
                    step,
                    "brain returned neither content nor tool calls"
                );
                return QueenDecision::hold("parse failure");
            };
            session.messages.push(ChatMessage {
                role: "assistant".into(),
                content: Some(content.clone()),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
            if let Some((decision, repaired)) = parse_decision(&content) {
                if repaired {
                    tracing::warn!(
                        target: BRAIN_LOG_TARGET,
                        model = %session.model,
                        step,
                        "decision json repaired before it could be read"
                    );
                }
                if !blank_hold(&decision) {
                    tracing::debug!(
                        target: BRAIN_LOG_TARGET,
                        model = %session.model,
                        step,
                        decision = %redacted_json(&serde_json::to_value(&decision).unwrap_or_default()),
                        "brain decision parsed"
                    );
                    return decision;
                }
                // The model wrote a tool call as prose (`{"name":"market",…}`)
                // and the parser lifted the trailing `{"actions":[]}` stub out
                // of it. There is no action and no reason, which the prompt
                // does not accept as an answer; ask once for the real one.
                tracing::debug!(
                    target: BRAIN_LOG_TARGET,
                    model = %session.model,
                    step,
                    content = %crate::redact::redact(&content),
                    "brain reply held with no actions and no rationale; asking again"
                );
                return self.repair_decision(session).await;
            }
            tracing::debug!(
                target: BRAIN_LOG_TARGET,
                model = %session.model,
                step,
                content = %crate::redact::redact(&content),
                "brain reply was not a valid decision; repairing"
            );
            return self.repair_decision(session).await;
        }
        tracing::debug!(
            target: BRAIN_LOG_TARGET,
            model = %session.model,
            steps = budget.steps,
            "brain exhausted its step budget"
        );
        QueenDecision::hold("step limit")
    }

    /// One extra no-tools turn when the model emitted invalid JSON. The bad
    /// assistant turn is already in `session.messages`, so the correction can
    /// point straight at it.
    async fn repair_decision(&self, session: &Session) -> QueenDecision {
        if self.over_budget() {
            self.budget_stopped.store(true, Ordering::Relaxed);
            return QueenDecision::hold(TOKEN_BUDGET_HOLD);
        }
        let mut wire = Vec::with_capacity(session.messages.len() + 2);
        wire.push(ChatMessage {
            role: "system".into(),
            content: Some(session.system.clone()),
            ..Default::default()
        });
        wire.extend(session.messages.iter().cloned());
        wire.push(ChatMessage {
            role: "user".into(),
            content: Some(REPAIR_NUDGE.into()),
            ..Default::default()
        });
        tracing::debug!(
            target: BRAIN_LOG_TARGET,
            model = %session.model,
            messages = wire.len(),
            "brain repair request"
        );
        let response = match self.transport.complete(&session.model, &wire, &[]).await {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    target: BRAIN_LOG_TARGET,
                    model = %session.model,
                    error = %err,
                    "brain repair transport failure"
                );
                return QueenDecision::hold(format!("{TRANSPORT_PREFIX} {err}"));
            }
        };
        if let Some(spend) = &self.spend {
            let charged = spend.charge(response.usage.input_tokens, response.usage.output_tokens);
            self.note_usage(response.usage, charged);
            if spend.remaining() <= Decimal::ZERO {
                return QueenDecision::hold(DAILY_CAP_HOLD);
            }
        } else {
            self.note_usage(response.usage, Decimal::ZERO);
        }
        tracing::debug!(
            target: BRAIN_LOG_TARGET,
            model = %session.model,
            content = response.content.as_deref().unwrap_or(""),
            "brain repair response"
        );
        let repaired = response.content.as_deref().and_then(parse_decision);
        match repaired {
            Some((decision, _)) if !blank_hold(&decision) => decision,
            // A second blank hold is not worth accepting either: the journal
            // should say the reply failed to parse, not record an empty one.
            _ => QueenDecision::hold("parse failure"),
        }
    }
}

/// A decision with neither an action nor a reason is not an answer. Accepting
/// it records a blank hold, silences the cycle, and hides the malformed reply
/// that produced it. A decision that does carry actions keeps them: the reason
/// is required, but the trade is not discarded over a missing sentence.
fn blank_hold(decision: &QueenDecision) -> bool {
    decision.actions.is_empty() && decision.rationale.trim().is_empty()
}

fn parse_decision(content: &str) -> Option<(QueenDecision, bool)> {
    let candidate = extract_json(content).unwrap_or_else(|| content.trim());
    let parsed = parse_candidate(candidate);
    // A balanced prefix can hide the rationale the model wrote after a
    // premature `}`. Prefer the rebuilt form when the reply names a rationale
    // the candidate dropped.
    let missing_rationale = parsed
        .as_ref()
        .is_some_and(|decision| decision.rationale.is_empty())
        && content.contains("\"rationale\"");
    if let Some(decision) = parsed.as_ref() {
        if !missing_rationale {
            return Some((decision.clone(), false));
        }
    }
    // The flag is true only when a repair produced the accepted form. A parse
    // that only survived via `.or(parsed)` is the original candidate, not a
    // repair.
    if let Some(fixed) = rebuild_decision_json(content).and_then(|fixed| parse_candidate(&fixed)) {
        return Some((fixed, true));
    }
    if let Some(fixed) = repair_decision_json(candidate).and_then(|fixed| parse_candidate(&fixed)) {
        return Some((fixed, true));
    }
    parsed.map(|decision| (decision, false))
}

/// Rebuild `{actions, rationale}` from the fields themselves rather than from
/// the delimiters around them. Models close the root or the actions array in
/// the wrong place, and leave a stray quote between the two; scanning each
/// value independently survives all of those.
fn rebuild_decision_json(content: &str) -> Option<String> {
    let actions = rebuild_actions(content)?;
    let rationale = field_value(content, "rationale")?;
    Some(match field_value(content, "reviewed") {
        Some(reviewed) => {
            format!(r#"{{"actions":{actions},"reviewed":{reviewed},"rationale":{rationale}}}"#)
        }
        None => format!(r#"{{"actions":{actions},"rationale":{rationale}}}"#),
    })
}

/// The action objects from the `actions` array, scanned one `{...}` at a time.
/// The array's own `]` is never trusted: it may be missing or duplicated. A
/// stray `{"rationale": ...}` wrapper ends the walk.
fn rebuild_actions(content: &str) -> Option<String> {
    let key = content.find("\"actions\"")?;
    let open = content[key..].find('[')? + key + 1;
    let mut rest = &content[open..];
    let mut objects = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if !rest.starts_with('{') {
            break;
        }
        let end = scan_value(rest)?;
        let object = &rest[..end];
        if object.contains("\"action\"") {
            objects.push(object);
        }
        rest = &rest[end..];
        if object.contains("\"rationale\"") {
            break;
        }
    }
    if objects.is_empty() {
        return None;
    }
    Some(format!("[{}]", objects.join(",")))
}

/// The raw JSON value of the last `"key": value` in `content`.
fn field_value<'a>(content: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let mut found = None;
    for (at, _) in content.match_indices(&needle) {
        let rest = content[at + needle.len()..].trim_start();
        let Some(value) = rest.strip_prefix(':') else {
            continue;
        };
        let value = value.trim_start();
        if let Some(end) = scan_value(value) {
            found = Some(&value[..end]);
        }
    }
    found
}

/// Length of the JSON value that starts `text`, string- and bracket-aware.
fn scan_value(text: &str) -> Option<usize> {
    match *text.as_bytes().first()? {
        b'"' => scan_string(text),
        open @ (b'[' | b'{') => scan_container(text, open),
        _ => text
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | ']'))
            .filter(|end| *end > 0),
    }
}

fn scan_string(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, &byte) in text.as_bytes().iter().enumerate().skip(1) {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            return Some(i + 1);
        }
    }
    None
}

/// Matching close for the container that opens `text`; nested containers of
/// the same kind are balanced, other kinds are ignored.
fn scan_container(text: &str, open: u8) -> Option<usize> {
    let close = if open == b'[' { b']' } else { b'}' };
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &byte) in text.as_bytes().iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        } else if byte == open {
            depth += 1;
        } else if byte == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}

fn parse_candidate(candidate: &str) -> Option<QueenDecision> {
    let value = serde_json::from_str::<Value>(candidate).ok()?;
    match crate::agent::validate::schema_validate_with_drops(value) {
        Ok((decision, dropped)) => {
            if !dropped.is_empty() {
                tracing::warn!(
                    target: BRAIN_LOG_TARGET,
                    dropped = ?dropped,
                    "decision actions dropped by the schema"
                );
            }
            Some(decision)
        }
        Err(_) => None,
    }
}

/// Models occasionally close `actions` before closing the last action object.
/// Repair the three observed shapes immediately before `"rationale"`:
/// `...]]` (missing `}`), `...]]}]` (extra `]`), and `...]}` (missing the
/// `actions` array close `]`).
fn repair_decision_json(candidate: &str) -> Option<String> {
    let idx = candidate.rfind(",\"rationale\"")?;
    let (head, tail) = candidate.split_at(idx);
    let trimmed = head.trim_end();
    let prefix = trimmed
        .strip_suffix("]]}]")
        .or_else(|| trimmed.strip_suffix("]]"))
        .or_else(|| trimmed.strip_suffix("]}"))?;
    Some(format!("{prefix}]}}]{tail}"))
}

/// Models often narrate before the JSON. Prefer the last fenced `json` block,
/// then fall back to the first balanced object in the text.
pub(crate) fn extract_json(text: &str) -> Option<&str> {
    if let Some(start) = text.rfind("```json") {
        let rest = &text[start + "```json".len()..];
        if let Some(end) = rest.find("```") {
            let block = rest[..end].trim();
            if block.starts_with('{') && block.ends_with('}') {
                return Some(block);
            }
        }
    }
    let start = text.find('{')?;
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &byte) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        COMPACT_PREVIEW_CHARS, ChatMessage, ToolCall, compact_tool_history, parse_candidate,
        parse_decision, rebuild_decision_json, repeated_phrase,
    };

    #[test]
    fn the_rebuild_keeps_the_reviewed_list() {
        // The rebuild path is for a reply whose delimiters broke, not for an
        // empty actions array (that parses without a repair).
        let malformed = r#"{"actions":[{"action":"hold","coin":"BTCUSDT","take_profit_px":"110"}],"reviewed":["BTCUSDT"],"rationale":"x""#;
        let rebuilt = rebuild_decision_json(malformed).expect("the fields are all present");
        let decision = parse_candidate(&rebuilt).expect("valid after the rebuild");
        assert_eq!(decision.reviewed[0].coin(), "BTCUSDT");
        assert!(!decision.reviewed[0].has_gate());
    }

    /// The same malformed shape `tests/brain.rs::repairs_extra_actions_bracket`
    /// already proves the brain recovers from. Reused verbatim so this test
    /// pins the flag, not the repair.
    #[test]
    fn an_extra_actions_bracket_is_repaired_and_reported() {
        let raw = r#"{"actions":[{"action":"hold","coin":"BTCUSDT","take_profit_px":"110","evidence":["x"]]}],"rationale":"hold"}"#;
        let (decision, repaired) = parse_decision(raw).expect("the extra bracket is repairable");
        assert_eq!(decision.actions.len(), 1);
        assert_eq!(decision.rationale, "hold");
        assert!(repaired, "a repaired parse must say so");
    }

    fn tool_batch(id: &str, body: &str) -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: "assistant".into(),
                tool_calls: vec![ToolCall {
                    id: id.into(),
                    name: "market".into(),
                    arguments: serde_json::json!({"coin": "BTCUSDT"}),
                }],
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                content: Some(body.into()),
                tool_call_id: Some(id.into()),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn old_tool_results_are_compacted_but_the_last_two_batches_are_verbatim() {
        let body = "x".repeat(5_000);
        let messages: Vec<ChatMessage> = ["a", "b", "c", "d"]
            .into_iter()
            .flat_map(|id| tool_batch(id, &body))
            .collect();
        let wire = compact_tool_history(&messages, 2);
        assert_eq!(wire.len(), messages.len(), "no message may be dropped");
        let compacted = wire[1].content.as_deref().expect("the result is present");
        assert!(compacted.contains("\"compacted\":true"), "{compacted}");
        assert!(
            compacted.contains('x'),
            "the preview keeps the opening data"
        );
        assert!(
            compacted.len() < body.len(),
            "an old result is compacted, not the whole body"
        );
        assert!(
            wire[3]
                .content
                .as_deref()
                .unwrap()
                .contains("\"compacted\":true"),
            "every result before the kept batches is compacted"
        );
        for index in [5, 7] {
            assert_eq!(
                wire[index].content.as_deref().map(str::len),
                Some(body.len()),
                "the last two batches stay verbatim"
            );
        }
        assert_eq!(
            wire[1].tool_call_id.as_deref(),
            Some("a"),
            "the pairing survives compaction"
        );
    }

    /// A candle array runs oldest-to-newest, and the bar that prices a stop is
    /// the last one. A head-only preview hides exactly that bar: on 2026-11-15
    /// the Queen anchored a short stop on a level 1.5h stale because the newest
    /// bars were the ones compaction dropped.
    #[test]
    fn a_compacted_series_keeps_its_newest_values() {
        let body = format!(
            "[{}]",
            (0..20)
                .map(|i| format!("{{\"open_time\":{i},\"close\":\"{i}\"}}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(body.chars().count() > COMPACT_PREVIEW_CHARS);
        let messages: Vec<ChatMessage> = ["a", "b"]
            .into_iter()
            .flat_map(|id| tool_batch(id, &body))
            .collect();
        let wire = compact_tool_history(&messages, 1);
        let compacted = wire[1].content.as_deref().expect("the result is present");
        let parsed: serde_json::Value = serde_json::from_str(compacted).expect("valid json");
        let preview = &parsed["preview"];
        assert_eq!(preview["elided"], 20, "the array count is reported");
        let rendered = preview.to_string();
        assert!(
            rendered.contains("\"close\":\"19\""),
            "the newest bar must survive compaction: {rendered}"
        );
        assert!(
            rendered.contains("\"close\":\"0\""),
            "the opening data must survive too: {rendered}"
        );
        assert!(
            compacted.len() < body.len(),
            "a compacted result is still a preview"
        );
    }

    /// A character window keeps whichever fields happen to sit at the ends. On
    /// 2026-11-23 the 720-char `indicators` result was cut inside
    /// `ema_cross_age_bars`, so the entry trigger was unreadable for every call
    /// older than the last batch. Every scalar field must survive, wherever it
    /// sorts.
    #[test]
    fn every_scalar_field_survives_compaction() {
        let mut payload = serde_json::Map::new();
        for i in 0..20 {
            payload.insert(
                format!("filler_padding_padding_{i:02}"),
                serde_json::json!(i),
            );
        }
        payload.insert("a_mid".into(), serde_json::json!(7));
        payload.insert("ema10".into(), serde_json::json!("61254.71"));
        payload.insert("ema_cross_age_bars".into(), serde_json::json!(3));
        payload.insert("z_trigger".into(), serde_json::json!(true));
        let body = serde_json::Value::Object(payload).to_string();
        assert!(body.chars().count() > COMPACT_PREVIEW_CHARS);

        let messages: Vec<ChatMessage> = [
            series("i1", "indicators", "1m", &body),
            series("m2", "market", "5m", "{}"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let wire = compact_tool_history(&messages, 1);
        let parsed: serde_json::Value =
            serde_json::from_str(wire[1].content.as_deref().unwrap()).expect("valid json");
        let preview = &parsed["preview"];
        assert_eq!(preview["ema_cross_age_bars"], 3, "{preview}");
        assert_eq!(preview["ema10"], "61254.71", "{preview}");
        assert_eq!(preview["a_mid"], 7, "{preview}");
        assert_eq!(preview["z_trigger"], true, "{preview}");
        assert_eq!(preview["filler_padding_padding_19"], 19, "{preview}");
    }

    /// The 2026-11-23 shape: the same plan restated until the step budget
    /// runs out. The words are lowercased and stripped of punctuation before
    /// the window is compared, so a comma or a capital does not hide it.
    #[test]
    fn a_restated_plan_is_detected() {
        let phrase = "we could request with n fifty but the preview is truncated so";
        let content = format!("{phrase}. {phrase}. {phrase}.");
        let found = repeated_phrase(&content).expect("the restatement is detected");
        assert!(found.starts_with("we could request"), "{found}");
    }

    #[test]
    fn ordinary_prose_is_not_a_repetition() {
        let text = "BTC is short-ordered on the 5m pair and the 1m cross is two \
                    bars old. The stop sits at 61150 and the target at 60500. No \
                    flow reading supports the short, so the board is a pass.";
        assert!(repeated_phrase(text).is_none(), "{text}");
    }

    #[test]
    fn a_decision_json_is_not_a_repetition() {
        let decision = r#"{"actions":[{"action":"hold","coin":"BTCUSDT","stop_px":"61000"},{"action":"hold","coin":"ETHUSDT","stop_px":"1700"}],"rationale":"no edge"}"#;
        assert!(repeated_phrase(decision).is_none(), "{decision}");
    }

    #[test]
    fn fewer_than_two_batches_are_never_compacted() {
        let body = "y".repeat(5_000);
        let messages = tool_batch("a", &body);
        let wire = compact_tool_history(&messages, 2);
        assert_eq!(wire[1].content.as_deref(), Some(body.as_str()));
    }

    #[test]
    fn a_clean_decision_is_not_reported_as_repaired() {
        let raw = r#"{"actions":[],"rationale":"no edge"}"#;
        let (decision, repaired) = parse_decision(raw).expect("clean");
        assert!(decision.actions.is_empty());
        assert!(!repaired, "a clean parse is not a repair");
    }

    fn batch(id: &str, name: &str, args: serde_json::Value, body: &str) -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: "assistant".into(),
                tool_calls: vec![ToolCall {
                    id: id.into(),
                    name: name.into(),
                    arguments: args,
                }],
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                content: Some(body.into()),
                tool_call_id: Some(id.into()),
                ..Default::default()
            },
        ]
    }

    fn series(id: &str, tool: &str, tf: &str, body: &str) -> Vec<ChatMessage> {
        batch(
            id,
            tool,
            serde_json::json!({"coin": "BTCUSDT", "tf": tf}),
            body,
        )
    }

    /// The 2026-11-23T18:19 shape: market(1m), indicators(1m), market(5m), news.
    /// The 1m array is the oldest result, so batch-count retention had already
    /// replaced it with a preview while the model was still trying to read the
    /// entry pair out of it.
    #[test]
    fn the_newest_series_per_coin_and_timeframe_survives_compaction() {
        let body = "z".repeat(10_000);
        let messages: Vec<ChatMessage> = [
            series("m1", "market", "1m", &body),
            series("i1", "indicators", "1m", &body),
            series("m5", "market", "5m", &body),
            batch("n1", "news", serde_json::json!({"coin": "BTCUSDT"}), &body),
        ]
        .into_iter()
        .flatten()
        .collect();
        let wire = compact_tool_history(&messages, 2);
        assert_eq!(wire.len(), messages.len(), "no message may be dropped");
        assert_eq!(
            wire[1].content.as_deref().map(str::len),
            Some(body.len()),
            "the 1m series stays whole four calls deep"
        );
        assert_eq!(
            wire[5].content.as_deref().map(str::len),
            Some(body.len()),
            "and so does the newest 5m series"
        );
        assert!(
            wire[3]
                .content
                .as_deref()
                .unwrap()
                .contains("\"compacted\":true"),
            "the older scalar reading is still compacted"
        );
        assert_eq!(
            wire[7].content.as_deref().map(str::len),
            Some(body.len()),
            "the newest batch is verbatim as before"
        );
    }

    /// The protection is bounded: a turn carries six whole series, not every
    /// array the model ever fetched. Past that the oldest is a preview again.
    #[test]
    fn a_turn_carries_only_the_newest_six_series() {
        let body = "w".repeat(10_000);
        let messages: Vec<ChatMessage> = ["1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h"]
            .into_iter()
            .enumerate()
            .flat_map(|(index, tf)| series(&format!("s{index}"), "market", tf, &body))
            .collect();
        let wire = compact_tool_history(&messages, 2);
        for index in [1, 3] {
            assert!(
                wire[index]
                    .content
                    .as_deref()
                    .unwrap()
                    .contains("\"compacted\":true"),
                "the two oldest series are compacted"
            );
        }
        for index in [5, 7, 9, 11] {
            assert_eq!(
                wire[index].content.as_deref().map(str::len),
                Some(body.len()),
                "the six newest series stay whole"
            );
        }
    }

    /// Only the newest series for a key is evidence. Once the model re-reads
    /// the same coin and timeframe, the earlier copy is stale and goes.
    #[test]
    fn an_older_series_of_the_same_key_is_still_compacted() {
        let body = "q".repeat(10_000);
        let messages: Vec<ChatMessage> = [
            series("old", "market", "1m", &body),
            series("new", "market", "1m", &body),
            series("i1", "indicators", "1m", &body),
            batch("n1", "news", serde_json::json!({"coin": "BTCUSDT"}), &body),
        ]
        .into_iter()
        .flatten()
        .collect();
        let wire = compact_tool_history(&messages, 2);
        assert!(
            wire[1]
                .content
                .as_deref()
                .unwrap()
                .contains("\"compacted\":true"),
            "the superseded series is compacted"
        );
        assert_eq!(
            wire[3].content.as_deref().map(str::len),
            Some(body.len()),
            "the newest series for the key is kept, though it is three batches back"
        );
    }
}
