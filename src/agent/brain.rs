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
    async fn complete(&self, model: &str, messages: &[ChatMessage])
    -> Result<ChatResponse, String>;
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
    ) -> Result<ChatResponse, String> {
        let wire: Vec<Value> = messages.iter().map(message_json).collect();
        let body = serde_json::json!({ "model": model, "messages": wire });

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

        let resp = request.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("chat status {}", resp.status()));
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

/// The Queen's multi-step tool loop over an OpenAI-compatible endpoint.
pub struct ChatToolBrain<T: ChatTransport> {
    transport: T,
    tools: Vec<ToolName>,
    spend: Option<Arc<crate::agent::spend::SpendTracker>>,
}

impl<T: ChatTransport> ChatToolBrain<T> {
    pub fn new(transport: T, tools: Vec<ToolName>) -> Self {
        Self {
            transport,
            tools,
            spend: None,
        }
    }

    #[must_use]
    pub fn with_spend(mut self, spend: Arc<crate::agent::spend::SpendTracker>) -> Self {
        self.spend = Some(spend);
        self
    }

    /// Run until a final JSON decision or the step budget is exhausted.
    /// A model that never concludes holds; it never guesses a trade.
    pub async fn run(
        &self,
        session: &mut Session,
        budget: Budget,
        ctx: &ToolCtx<'_>,
    ) -> QueenDecision {
        for _ in 0..budget.steps {
            let response = match self
                .transport
                .complete(&session.model, &session.messages)
                .await
            {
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
            return parse_decision(&content);
        }
        QueenDecision::hold("step limit")
    }
}

fn parse_decision(content: &str) -> QueenDecision {
    let trimmed = content.trim();
    let trimmed = trimmed
        .strip_prefix("```json")
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(trimmed)
        .trim();
    match crate::agent::validate::schema_validate(
        serde_json::from_str::<serde_json::Value>(trimmed).unwrap_or(serde_json::Value::Null),
    ) {
        Ok(decision) => decision,
        Err(_) => QueenDecision::hold("parse failure"),
    }
}
