use async_trait::async_trait;
use rust_decimal::Decimal;
use serde_json::Value;

use crate::agent::tools::{ToolCtx, ToolName, call_named};
use crate::agent::types::QueenDecision;

#[derive(Debug, Clone)]
pub struct Budget {
    pub steps: u32,
    pub usd: Decimal,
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
}

#[async_trait]
pub trait ChatTransport: Send + Sync {
    async fn complete(
        &self,
        model: &str,
        messages: &[ChatMessage],
    ) -> Result<ChatResponse, String>;
}

/// The Queen's multi-step tool loop over an OpenAI-compatible endpoint.
pub struct ChatToolBrain<T: ChatTransport> {
    transport: T,
    tools: Vec<ToolName>,
}

impl<T: ChatTransport> ChatToolBrain<T> {
    pub fn new(transport: T, tools: Vec<ToolName>) -> Self {
        Self { transport, tools }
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

            if !response.tool_calls.is_empty() {
                session.messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: response.content.clone(),
                    tool_calls: response.tool_calls.clone(),
                    tool_call_id: None,
                });
                for call in &response.tool_calls {
                    let allowed = self.tools.is_empty() || self.tools.iter().any(|t| {
                        ToolName::parse(&call.name).is_some_and(|n| n == *t)
                    });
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
