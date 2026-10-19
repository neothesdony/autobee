use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

use crate::agent::tools::{ToolCtx, ToolName, call_named};
use crate::agent::types::QueenDecision;
use crate::archive::Archive;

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

/// OpenAI-compatible chat client (Ollama, OpenRouter, OpenCode, local).
pub struct HttpChat {
    client: reqwest::Client,
    base: String,
    api_key: Option<String>,
    timeout: std::time::Duration,
    trace: Option<Arc<Archive>>,
}

impl HttpChat {
    pub fn new(base: impl Into<String>, api_key: Option<String>, timeout_ms: u64) -> Self {
        Self {
            client: reqwest::Client::new(),
            base: base.into(),
            api_key,
            timeout: std::time::Duration::from_millis(timeout_ms.max(100)),
            trace: None,
        }
    }

    #[must_use]
    pub fn with_trace(mut self, archive: Arc<Archive>) -> Self {
        self.trace = Some(archive);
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

        let resp = request.send().await.map_err(|e| {
            if e.is_timeout() {
                format!("request timeout after {}ms", self.timeout.as_millis())
            } else if e.is_connect() {
                format!("connect error: {e}")
            } else {
                e.to_string()
            }
        })?;
        let status = resp.status();
        if !status.is_success() {
            let detail = resp.text().await.unwrap_or_default();
            let detail: String = detail.chars().take(600).collect();
            return Err(format!("chat status {status}: {detail}"));
        }
        let value: Value = resp.json().await.map_err(|e| e.to_string())?;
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
            archive.write_json(
                &format!(
                    "traces/{}.json",
                    chrono::Utc::now().format("%Y%m%d-%H%M%S-%6f")
                ),
                &serde_json::json!({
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
                }),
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

        Ok(ChatResponse {
            content,
            tool_calls,
            usage,
        })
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
If there is no edge, return actions: [] and state why.";

const FINAL_NUDGE: &str =
    "You have reached the step budget. Return ONLY the final JSON decision now. Do not call tools.";

const REPAIR_NUDGE: &str =
    "Your previous reply was not valid JSON. Return ONLY one valid JSON object matching the \
     decision schema, with no prose or markdown. Close every action object with `}` before \
     closing the actions array, and do not add trailing commas.";

/// The Queen's multi-step tool loop over an OpenAI-compatible endpoint.
pub struct ChatToolBrain<T: ChatTransport> {
    transport: T,
    tools: Vec<ToolName>,
    definitions: Vec<Value>,
    spend: Option<Arc<crate::agent::spend::SpendTracker>>,
}

impl<T: ChatTransport> ChatToolBrain<T> {
    pub fn new(transport: T, tools: Vec<ToolName>) -> Self {
        let definitions = crate::agent::tools::definitions(&tools);
        Self {
            transport,
            tools,
            definitions,
            spend: None,
        }
    }

    #[must_use]
    pub fn with_spend(mut self, spend: Arc<crate::agent::spend::SpendTracker>) -> Self {
        self.spend = Some(spend);
        self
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
        let response = self
            .transport
            .complete(&session.model, &wire, &[])
            .await
            .ok()?;
        if let Some(spend) = &self.spend {
            spend.charge(response.usage.input_tokens, response.usage.output_tokens);
        }
        response.content
    }

    /// Run until a final JSON decision or the step budget is exhausted.
    /// A model that never concludes holds; it never guesses a trade.
    pub async fn run(
        &self,
        session: &mut Session,
        budget: Budget,
        ctx: &ToolCtx<'_>,
    ) -> QueenDecision {
        for step in 0..budget.steps {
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
                wire.extend(session.messages.iter().cloned());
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
            let response = match self.transport.complete(&session.model, &wire, tools).await {
                Ok(response) => response,
                Err(err) => return QueenDecision::hold(format!("transport failure: {err}")),
            };

            if let Some(spend) = &self.spend {
                spend.charge(response.usage.input_tokens, response.usage.output_tokens);
                if spend.remaining() <= Decimal::ZERO {
                    return QueenDecision::hold("daily cap");
                }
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
                    let result = if allowed {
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
                return QueenDecision::hold("parse failure");
            };
            session.messages.push(ChatMessage {
                role: "assistant".into(),
                content: Some(content.clone()),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
            if let Some(decision) = parse_decision(&content) {
                return decision;
            }
            return self.repair_decision(session).await;
        }
        QueenDecision::hold("step limit")
    }

    /// One extra no-tools turn when the model emitted invalid JSON. The bad
    /// assistant turn is already in `session.messages`, so the correction can
    /// point straight at it.
    async fn repair_decision(&self, session: &Session) -> QueenDecision {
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
        let response = match self.transport.complete(&session.model, &wire, &[]).await {
            Ok(response) => response,
            Err(err) => return QueenDecision::hold(format!("transport failure: {err}")),
        };
        if let Some(spend) = &self.spend {
            spend.charge(response.usage.input_tokens, response.usage.output_tokens);
            if spend.remaining() <= Decimal::ZERO {
                return QueenDecision::hold("daily cap");
            }
        }
        response
            .content
            .as_deref()
            .and_then(parse_decision)
            .unwrap_or_else(|| QueenDecision::hold("parse failure"))
    }
}

fn parse_decision(content: &str) -> Option<QueenDecision> {
    let candidate = extract_json(content).unwrap_or_else(|| content.trim());
    parse_candidate(candidate)
        .or_else(|| repair_decision_json(candidate).and_then(|fixed| parse_candidate(&fixed)))
}

fn parse_candidate(candidate: &str) -> Option<QueenDecision> {
    let value = serde_json::from_str::<Value>(candidate).ok()?;
    crate::agent::validate::schema_validate(value).ok()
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
