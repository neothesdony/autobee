use std::sync::{Arc, Mutex};

use autobees::agent::brain::{ChatMessage, ChatTransport, HttpChat};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server that answers one chat completion and records the request body it
/// was given. The body is the only place the temperature can be seen: it is a
/// request field, not a model name.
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

async fn body_for(temperature: Option<f64>) -> Value {
    let (base, seen) = recorder().await;
    let mut chat = HttpChat::new(base, None, 5_000);
    if let Some(temperature) = temperature {
        chat = chat.with_temperature(temperature);
    }
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("hello".into()),
        ..Default::default()
    }];
    chat.complete("test-model", &messages, &[])
        .await
        .expect("complete");
    seen.lock().expect("lock").clone()
}

/// The configured value must appear on the wire under the OpenAI-compatible
/// field name, so every provider behind this endpoint reads the same knob.
#[tokio::test]
async fn the_temperature_reaches_the_wire() {
    let body = body_for(Some(0.2)).await;
    assert_eq!(
        body["temperature"].as_f64(),
        Some(0.2),
        "the request must carry temperature=0.2: {body}"
    );
}

/// A client that was never given a temperature must omit the field, leaving
/// the model's own default untouched rather than silently sending 1.0.
#[tokio::test]
async fn the_unset_temperature_is_absent_from_the_wire() {
    let body = body_for(None).await;
    assert!(
        body.get("temperature").is_none(),
        "the request must omit temperature when it is unset: {body}"
    );
}

/// The knob is a request field, not a model name. Changing it must never
/// change which model answers.
#[tokio::test]
async fn the_temperature_does_not_change_the_model() {
    let body = body_for(Some(0.1)).await;
    assert_eq!(
        body["model"].as_str(),
        Some("test-model"),
        "the model must not be rewritten by the temperature knob: {body}"
    );
}

/// The trace is the audit trail. It must record the value the request carried
/// so a run read after the fact can be reproduced.
#[tokio::test]
async fn the_trace_records_the_temperature_that_was_sent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let archive = Arc::new(autobees::archive::Archive::new(dir.path(), "paper", 365));
    let (base, _seen) = recorder().await;
    let chat = HttpChat::new(base, None, 5_000)
        .with_temperature(0.2)
        .with_trace(archive);
    let messages = vec![ChatMessage {
        role: "user".into(),
        content: Some("hello".into()),
        ..Default::default()
    }];
    chat.complete("test-model", &messages, &[])
        .await
        .expect("complete");

    let entry = std::fs::read_dir(dir.path().join("traces"))
        .expect("traces dir")
        .next()
        .expect("one trace")
        .expect("entry");
    let text = std::fs::read_to_string(entry.path()).expect("trace");
    let trace: Value = serde_json::from_str(&text).expect("trace json");
    assert_eq!(
        trace["temperature"].as_f64(),
        Some(0.2),
        "the trace must record the temperature: {trace}"
    );
}
