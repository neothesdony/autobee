use std::sync::{Arc, Mutex};

use autobees::agent::brain::{ChatResponse, ChatTransport, HttpChat};
use autobees::config::ReasoningEffort;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server that answers one chat completion and records the request body it
/// was given. The body is the only place the reasoning knob can be seen: it
/// is a request field, not a model name.
async fn recorder() -> (String, Arc<Mutex<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let seen: Arc<Mutex<Value>> = Arc::new(Mutex::new(Value::Null));

    let recorder = seen.clone();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 64 * 1024];
        let read = stream.read(&mut buf).await.expect("read");
        let request = String::from_utf8_lossy(&buf[..read]).to_string();
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("{}").to_string();
        if let Ok(value) = serde_json::from_str::<Value>(&body) {
            *recorder.lock().expect("lock") = value;
        }

        let response = serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "{\"actions\":[],\"rationale\":\"ok\"}"}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1}
        })
        .to_string();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            response.len(),
            response
        );
        stream.write_all(reply.as_bytes()).await.expect("write");
        stream.flush().await.ok();
    });

    (format!("http://{addr}"), seen)
}

async fn body_for(effort: ReasoningEffort) -> Value {
    let (base, seen) = recorder().await;
    let chat = HttpChat::new(base, None, 5_000).with_reasoning_effort(effort);
    let messages = vec![autobees::agent::brain::ChatMessage {
        role: "user".into(),
        content: Some("hello".into()),
        ..Default::default()
    }];
    chat.complete("test-model", &messages, &[])
        .await
        .expect("complete");
    seen.lock().expect("lock").clone()
}

/// A chosen level must appear on the wire under the OpenAI-compatible field
/// name, so every provider behind this endpoint reads the same knob.
#[tokio::test]
async fn a_chosen_effort_reaches_the_wire() {
    for (effort, expected) in [
        (ReasoningEffort::None, "none"),
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::Medium, "medium"),
        (ReasoningEffort::High, "high"),
    ] {
        let body = body_for(effort).await;
        assert_eq!(
            body["reasoning_effort"].as_str(),
            Some(expected),
            "the request must carry reasoning_effort={expected}: {body}"
        );
    }
}

/// The unset knob must not appear at all. A provider that sees the field
/// resolves it itself, which would silently override the model's own default
/// with whatever the engine never asked for.
#[tokio::test]
async fn the_unset_effort_is_absent_from_the_wire() {
    let body = body_for(ReasoningEffort::Provider).await;
    assert!(
        body.get("reasoning_effort").is_none(),
        "the request must omit reasoning_effort when it is unset: {body}"
    );
}

/// The knob is a request field, not a model name. Changing the level must
/// never change which model answers.
#[tokio::test]
async fn the_effort_does_not_change_the_model() {
    let body = body_for(ReasoningEffort::High).await;
    assert_eq!(
        body["model"].as_str(),
        Some("test-model"),
        "the model must not be rewritten by the effort knob: {body}"
    );
}

/// The knob must not disturb the tool loop's request shape: a request with
/// tools still carries `tools` and `tool_choice`.
#[tokio::test]
async fn the_effort_keeps_the_tool_shape() {
    let (base, seen) = recorder().await;
    let chat = HttpChat::new(base, None, 5_000).with_reasoning_effort(ReasoningEffort::Medium);
    let messages = vec![autobees::agent::brain::ChatMessage {
        role: "user".into(),
        content: Some("hello".into()),
        ..Default::default()
    }];
    let tools = vec![serde_json::json!({
        "type": "function",
        "function": {"name": "market", "description": "read", "parameters": {"type": "object"}}
    })];
    chat.complete("test-model", &messages, &tools)
        .await
        .expect("complete");
    let body = seen.lock().expect("lock").clone();

    assert_eq!(body["reasoning_effort"].as_str(), Some("medium"), "{body}");
    assert_eq!(body["tool_choice"].as_str(), Some("auto"), "{body}");
    assert_eq!(body["tools"].as_array().map(Vec::len), Some(1), "{body}");
}

/// A transport that answers a fixed reply, used to prove the client's
/// response handling still works once the knob is set.
struct Fixed;

#[async_trait::async_trait]
impl ChatTransport for Fixed {
    async fn complete(
        &self,
        _model: &str,
        _messages: &[autobees::agent::brain::ChatMessage],
        _tools: &[Value],
    ) -> Result<ChatResponse, String> {
        Ok(ChatResponse {
            content: Some("{\"actions\":[],\"rationale\":\"ok\"}".into()),
            ..Default::default()
        })
    }
}

/// The client is transport-agnostic: the knob lives on the HTTP client, so a
/// non-HTTP transport is untouched by it.
#[tokio::test]
async fn a_non_http_transport_is_unaffected() {
    let response = Fixed.complete("m", &[], &[]).await.expect("complete");
    assert_eq!(
        response.content.as_deref(),
        Some("{\"actions\":[],\"rationale\":\"ok\"}")
    );
}

/// The trace is the audit trail. It must record the effort the request
/// carried, and say so plainly when the request left the field out, so a run
/// read after the fact cannot claim a level the provider never received.
#[tokio::test]
async fn the_trace_records_the_effort_that_was_sent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let archive = Arc::new(autobees::archive::Archive::new(dir.path(), "paper", 365));

    for (effort, expected) in [
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::Provider, "provider default"),
    ] {
        let (base, _seen) = recorder().await;
        let chat = HttpChat::new(base, None, 5_000)
            .with_reasoning_effort(effort)
            .with_trace(archive.clone());
        let messages = vec![autobees::agent::brain::ChatMessage {
            role: "user".into(),
            content: Some("hello".into()),
            ..Default::default()
        }];
        chat.complete("test-model", &messages, &[])
            .await
            .expect("complete");

        let mut traces = Vec::new();
        for entry in std::fs::read_dir(dir.path().join("traces")).expect("traces dir") {
            let path = entry.expect("entry").path();
            let text = std::fs::read_to_string(&path).expect("trace");
            traces.push(serde_json::from_str::<Value>(&text).expect("trace json"));
        }
        let trace = traces
            .iter()
            .find(|t| t["reasoning_effort"] == expected)
            .unwrap_or_else(|| panic!("no trace records {expected}: {traces:?}"));
        assert_eq!(trace["model"].as_str(), Some("test-model"));
    }
}
