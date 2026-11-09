# Telegram Alerts Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Send operational alerts to Telegram natively, using two env keys, alongside the existing webhook.

**Architecture:** Replace the single `Sink` in `alerts.rs` with a `Sinks` value holding an optional webhook and an optional Telegram bot. `init` arms whichever are complete; `send` dedupes once and fires one request per sink. Telegram uses the Bot API `sendMessage` JSON endpoint.

**Tech Stack:** Rust 2024, `reqwest` with the existing `json` feature, `serde_json`.

**Spec:** `docs/superpowers/specs/2026-11-09-telegram-alerts-design.md`

## Global Constraints

- No new dependencies; `reqwest` already has `rustls-tls` and `json`.
- `ALERT_TELEGRAM_BOT_TOKEN` and `ALERT_TELEGRAM_CHAT_ID` are both required.
- The token is never logged: it is part of the URL, so request errors stay ignored.
- `.env` is not touched; only `.env.example`.
- Tests live inline in `src/alerts.rs`; `/tests/` is gitignored.
- `cargo clippy --lib` clean; touched files rustfmt-clean.
- Commit only the files named in the task. `par2.json` is untracked.

## Review Focus

1. **Both keys set** — one Telegram request per alert body, with the Bot API URL and JSON fields. Pinned by `the_telegram_request_is_the_bot_api_send_message` and `the_webhook_and_telegram_can_both_be_armed`.
2. **One key set** — Telegram is disabled and no request is attempted. Pinned by `telegram_needs_both_keys`.
3. **No keys set** — behavior identical to today: no sink, no-op send. Pinned by `sending_without_a_webhook_is_a_no_op`.
4. **Long body** — 5000 characters must be truncated to 4096, not rejected by Telegram. Pinned by `telegram_text_is_capped`.

---

### Task 1: Add the Telegram sink

**Files:**
- Modify: `src/alerts.rs` (module body and tests)
- Modify: `src/config.rs:217` (fields), `src/config.rs:406` (parsing)
- Modify: `src/main.rs:44` (init call)
- Modify: `.env.example:185-190` (document the keys)

**Interfaces:**
- Consumes: `crate::redact::redact`, `reqwest::Client`, `serde_json::{json, Value}`.
- Produces: `alerts::init(webhook: Option<&str>, token: Option<&str>, chat_id: Option<&str>) -> bool`; `Config.alert_telegram_token: Option<String>`; `Config.alert_telegram_chat_id: Option<String>`.

- [ ] **Step 1: Write the failing tests**

Replace the `tests` module in `src/alerts.rs` with:

```rust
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --lib alerts`

Expected: compile error — `cannot find function telegram_from`, `sinks_from`, `telegram_request`, `telegram_text`.

- [ ] **Step 3: Refactor `src/alerts.rs`**

Add `use serde_json::{Value, json};` and update the module doc comment to say
"Webhook and Telegram alerts", replacing the Slack/Discord claim with
"ntfy.sh or a relay that accepts a plain-text body".

Add the constants and types:

```rust
const TELEGRAM_MAX_CHARS: usize = 4096;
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
```

Add the pure helpers:

```rust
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
```

Rewrite `init` to take three options. Warn when exactly one Telegram key is
present, then arm only complete sinks and return whether any is armed:

```rust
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
```

Rewrite `send` to keep the existing redaction and dedupe, then spawn one
fire-and-forget request per armed sink. Keep the webhook request byte-for-byte
as today (plain body, `Title: autobees`); Telegram uses
`telegram_request(TELEGRAM_API, ...)` and `.json(&payload)`. Never log the URL
or the error.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test --lib alerts`

Expected: 5 passed, 0 failed.

- [ ] **Step 5: Wire the config and boot**

In `src/config.rs`, after `alert_webhook_url`, add:

```rust
    /// Telegram bot token for operational alerts. Requires the chat id too.
    pub alert_telegram_token: Option<String>,
    /// Telegram chat id for operational alerts. Requires the token too.
    pub alert_telegram_chat_id: Option<String>,
```

In `Config::load`, after `alert_webhook_url`:

```rust
            alert_telegram_token: get("ALERT_TELEGRAM_BOT_TOKEN"),
            alert_telegram_chat_id: get("ALERT_TELEGRAM_CHAT_ID"),
```

In `src/main.rs`, replace the one-argument call:

```rust
    alerts::init(
        cfg.alert_webhook_url.as_deref(),
        cfg.alert_telegram_token.as_deref(),
        cfg.alert_telegram_chat_id.as_deref(),
    );
```

- [ ] **Step 6: Document the keys**

In `.env.example`, after the `ALERT_WEBHOOK_URL=` block, add:

```
# Telegram alerts. Both are required; either one alone disables Telegram.
# Bot token from @BotFather; chat id from the chat (negative for groups).
ALERT_TELEGRAM_BOT_TOKEN=
ALERT_TELEGRAM_CHAT_ID=
```

Also correct the webhook comment: it currently claims Slack and Discord work
with a plain body, which they do not. Say "ntfy.sh or a relay that accepts a
plain-text body".

- [ ] **Step 7: Run the full checks**

Run: `cargo test --lib`

Expected: all lib tests pass (119 before this change, plus the four new ones).

Run: `cargo test`

Expected: full suite green, including the binary.

Run: `cargo clippy --lib`

Expected: no warnings or errors.

Run: `rustfmt --check --edition 2024 src/alerts.rs src/config.rs src/main.rs`

Expected: exit 0, no diff.

- [ ] **Step 8: Commit**

```bash
git add src/alerts.rs src/config.rs src/main.rs .env.example
git commit -m "feat(alerts): send operational alerts to telegram"
```

---

## Self-Review

- **Spec coverage:** T1 (two keys, half-config disabled) → Steps 1, 3, 5; T2 (fan-out, shared dedupe) → Steps 1, 3; T3 (Bot API JSON) → Steps 1, 3; T4 (4096 cap) → Steps 1, 3; T5 (fire-and-forget, no token logging) → Step 3; T6 (three-argument `init`) → Steps 3, 5; T7 (`.env.example` only) → Step 6.
- **Step scan:** each step is one action with a checkable result; the only open choice left to the implementer is the body of `send`, whose request shapes and logging rule are fixed above.
- **Type consistency:** `Telegram`, `Sinks`, `telegram_from`, `sinks_from`, `telegram_request`, `telegram_text`, and the three `init` arguments use the same names and types throughout.
- **Review Focus:** all four lines have a test in Task 1.
- **Proportion:** one task, one commit; the plan is longer than the diff because the test assertions and the JSON contract are the deliverable.
