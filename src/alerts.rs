//! Webhook and Telegram alerts.
//!
//! The engine already journals everything, but a journal only helps someone
//! who is already looking at the board. The failures that cost money — a
//! rejected stop, a venue book that disagrees with the local one, a dead
//! market feed — are exactly the ones nobody is watching for at 3am. This
//! posts a single line to `ALERT_WEBHOOK_URL` (ntfy.sh or a relay that accepts
//! a plain-text body) and, when configured, to Telegram.
//!
//! Both sinks are redacted and deduplicated so a repeating failure cannot turn
//! into a flood.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::redact::redact;

/// The same text is sent at most once per this window.
const DEDUPE: Duration = Duration::from_secs(600);

/// Telegram's per-message character limit. A longer body is rejected whole.
const TELEGRAM_MAX_CHARS: usize = 4096;

/// The public Bot API base.
const TELEGRAM_API: &str = "https://api.telegram.org";

struct Telegram {
    token: String,
    chat_id: String,
}

struct Sinks {
    webhook: Option<String>,
    telegram: Option<Telegram>,
    client: reqwest::Client,
    seen: Mutex<HashMap<String, Instant>>,
}

static SINKS: OnceLock<Sinks> = OnceLock::new();

/// Arm the configured sinks. A blank webhook and no Telegram pair disable
/// alerts; returns whether at least one sink is armed.
pub fn init(webhook: Option<&str>, token: Option<&str>, chat_id: Option<&str>) -> bool {
    let token_set = token.map(str::trim).is_some_and(|v| !v.is_empty());
    let chat_set = chat_id.map(str::trim).is_some_and(|v| !v.is_empty());
    if token_set != chat_set {
        tracing::warn!(
            "telegram alerts need both ALERT_TELEGRAM_BOT_TOKEN and ALERT_TELEGRAM_CHAT_ID; disabled"
        );
    }
    let (webhook, telegram) = sinks_from(webhook, token, chat_id);
    if webhook.is_none() && telegram.is_none() {
        return false;
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    SINKS
        .set(Sinks {
            webhook,
            telegram,
            client,
            seen: Mutex::new(HashMap::new()),
        })
        .is_ok()
}

fn telegram_from(token: Option<&str>, chat_id: Option<&str>) -> Option<Telegram> {
    let token = token.map(str::trim).filter(|v| !v.is_empty())?;
    let chat_id = chat_id.map(str::trim).filter(|v| !v.is_empty())?;
    Some(Telegram {
        token: token.to_string(),
        chat_id: chat_id.to_string(),
    })
}

fn sinks_from(
    webhook: Option<&str>,
    token: Option<&str>,
    chat_id: Option<&str>,
) -> (Option<String>, Option<Telegram>) {
    let webhook = webhook
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string);
    (webhook, telegram_from(token, chat_id))
}

fn telegram_request(base: &str, token: &str, chat_id: &str, body: &str) -> (String, Value) {
    let url = format!("{}/bot{token}/sendMessage", base.trim_end_matches('/'));
    let payload = json!({
        "chat_id": chat_id,
        "text": telegram_text(body),
        "disable_web_page_preview": true,
    });
    (url, payload)
}

fn telegram_text(body: &str) -> String {
    body.chars().take(TELEGRAM_MAX_CHARS).collect()
}

/// Send an alert. Never blocks the caller and never fails the caller: an
/// unreachable sink must not stop the engine.
pub fn send(text: impl AsRef<str>) {
    let Some(sinks) = SINKS.get() else {
        return;
    };
    let body = redact(text.as_ref());
    if body.trim().is_empty() {
        return;
    }
    {
        let Ok(mut seen) = sinks.seen.lock() else {
            return;
        };
        let now = Instant::now();
        // Prune so a long-running engine does not grow this forever.
        seen.retain(|_, at| now.duration_since(*at) < DEDUPE);
        if let Some(at) = seen.get(&body) {
            if now.duration_since(*at) < DEDUPE {
                return;
            }
        }
        seen.insert(body.clone(), now);
    }
    if let Some(url) = &sinks.webhook {
        let client = sinks.client.clone();
        let url = url.clone();
        let body = body.clone();
        tokio::spawn(async move {
            let _ = client
                .post(url)
                .header("Title", "autobees")
                .body(body)
                .send()
                .await;
        });
    }
    if let Some(telegram) = &sinks.telegram {
        let client = sinks.client.clone();
        let token = telegram.token.clone();
        let chat_id = telegram.chat_id.clone();
        tokio::spawn(async move {
            let (url, payload) = telegram_request(TELEGRAM_API, &token, &chat_id, &body);
            // The token is part of `url`; never log this request or its error.
            let _ = client.post(url).json(&payload).send().await;
        });
    }
}

/// True when at least one sink is armed. Tests use it to assert the no-op path.
pub fn armed() -> bool {
    SINKS.get().is_some()
}

#[cfg(test)]
mod tests {
    use super::{armed, send, sinks_from, telegram_from, telegram_request, telegram_text};

    #[test]
    fn sending_without_a_webhook_is_a_no_op() {
        assert!(!armed());
        send("nothing to see");
    }

    #[test]
    fn telegram_needs_both_keys() {
        assert!(telegram_from(None, None).is_none());
        assert!(telegram_from(Some("token"), None).is_none());
        assert!(telegram_from(None, Some("42")).is_none());
        assert!(telegram_from(Some("   "), Some("42")).is_none());
        let both = telegram_from(Some(" token "), Some(" 42 ")).expect("both keys");
        assert_eq!(both.token, "token");
        assert_eq!(both.chat_id, "42");
    }

    #[test]
    fn the_webhook_and_telegram_can_both_be_armed() {
        let (webhook, telegram) = sinks_from(Some("https://ntfy.sh/x"), Some("t"), Some("42"));
        assert_eq!(webhook.as_deref(), Some("https://ntfy.sh/x"));
        assert!(telegram.is_some());

        let (webhook, telegram) = sinks_from(None, Some("t"), Some("42"));
        assert!(webhook.is_none());
        assert!(telegram.is_some());
    }

    #[test]
    fn the_telegram_request_is_the_bot_api_send_message() {
        let (url, payload) =
            telegram_request("https://api.telegram.org", "123:abc", "-10042", "hello");
        assert_eq!(url, "https://api.telegram.org/bot123:abc/sendMessage");
        assert_eq!(payload["chat_id"], "-10042");
        assert_eq!(payload["text"], "hello");
        assert_eq!(payload["disable_web_page_preview"], true);
    }

    #[test]
    fn telegram_text_is_capped() {
        let long = "x".repeat(5000);
        assert_eq!(telegram_text(&long).chars().count(), 4096);
    }
}
