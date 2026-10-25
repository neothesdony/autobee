//! Webhook alerts.
//!
//! The engine already journals everything, but a journal only helps someone
//! who is already looking at the board. The failures that cost money — a
//! rejected stop, a venue book that disagrees with the local one, a dead
//! market feed — are exactly the ones nobody is watching for at 3am. This
//! posts a single line to `ALERT_WEBHOOK_URL` (ntfy.sh, Slack, Discord, a
//! script), redacted and deduplicated so a repeating failure cannot turn into
//! a flood.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::redact::redact;

/// The same text is sent at most once per this window.
const DEDUPE: Duration = Duration::from_secs(600);

struct Sink {
    url: String,
    client: reqwest::Client,
    seen: Mutex<HashMap<String, Instant>>,
}

static SINK: OnceLock<Sink> = OnceLock::new();

/// Arm the webhook. A blank URL disables alerts; returns whether it is armed.
pub fn init(url: Option<&str>) -> bool {
    let Some(url) = url.map(str::trim).filter(|u| !u.is_empty()) else {
        return false;
    };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default();
    SINK.set(Sink {
        url: url.to_string(),
        client,
        seen: Mutex::new(HashMap::new()),
    })
    .is_ok()
}

/// Send an alert. Never blocks the caller and never fails the caller: an
/// unreachable webhook must not stop the engine.
pub fn send(text: impl AsRef<str>) {
    let Some(sink) = SINK.get() else {
        return;
    };
    let body = redact(text.as_ref());
    if body.trim().is_empty() {
        return;
    }
    {
        let Ok(mut seen) = sink.seen.lock() else {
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
    let client = sink.client.clone();
    let url = sink.url.clone();
    tokio::spawn(async move {
        let _ = client
            .post(url)
            .header("Title", "autobees")
            .body(body)
            .send()
            .await;
    });
}

/// True when a webhook is armed. Tests use it to assert the no-op path.
pub fn armed() -> bool {
    SINK.get().is_some()
}

#[cfg(test)]
mod tests {
    use super::{armed, send};

    #[test]
    fn sending_without_a_webhook_is_a_no_op() {
        assert!(!armed());
        send("nothing to see");
    }
}
