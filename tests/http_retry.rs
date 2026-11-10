use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autobees::agent::brain::{ChatMessage, ChatTransport, HttpChat};

fn chat(base: String) -> HttpChat {
    HttpChat::new(base, None, 5_000)
}

fn user() -> ChatMessage {
    ChatMessage {
        role: "user".into(),
        content: Some("hi".into()),
        ..Default::default()
    }
}

/// A transient provider failure is worth one retry: the cycle keeps its
/// decision instead of holding on a blip.
#[tokio::test]
async fn a_503_is_retried_once_and_then_succeeds() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let n = seen.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                stream
                    .write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .unwrap();
            } else {
                let body = r#"{"choices":[{"message":{"content":"{}"}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        }
    });

    let response = chat(format!("http://{addr}"))
        .complete("m", &[user()], &[])
        .await
        .expect("the second attempt succeeds");

    assert_eq!(response.content.as_deref(), Some("{}"));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

/// A 4xx is the request's fault. Retrying it pays twice for the same
/// rejection and delays the hold.
#[tokio::test]
async fn a_400_is_not_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);
        seen.fetch_add(1, Ordering::SeqCst);
        stream
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .unwrap();
    });

    let result = chat(format!("http://{addr}"))
        .complete("m", &[user()], &[])
        .await;

    assert!(result.is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

/// A read timeout may already have been billed by the provider. Retrying it
/// doubles the cost of the same failure, so the cycle holds instead.
#[tokio::test]
async fn a_read_timeout_is_not_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        while let Ok((_stream, _)) = listener.accept() {
            seen.fetch_add(1, Ordering::SeqCst);
            // Hold the connection open and never answer.
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });

    let result = HttpChat::new(format!("http://{addr}"), None, 100)
        .complete("m", &[user()], &[])
        .await;

    assert!(result.is_err());
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "a timeout must not be retried"
    );
}
