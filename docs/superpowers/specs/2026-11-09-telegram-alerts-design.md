# Telegram Alerts — Design

**Date:** 2026-11-09
**Status:** approved for planning

## Goal

Deliver the engine's operational alerts to Telegram natively, alongside the
existing generic webhook. Two env keys; no relay process.

## Why

`alerts::send` posts a plain-text body with a `Title` header — the ntfy.sh
shape. Telegram's Bot API needs `POST /bot<token>/sendMessage` with JSON
`chat_id` and `text`, so the URL alone cannot reach it, and a relay is another
process to keep alive at 3am. The engine already has `reqwest` with the `json`
feature; native support is one request builder and a few tests.

## Decisions

- **T1.** Two keys: `ALERT_TELEGRAM_BOT_TOKEN` and `ALERT_TELEGRAM_CHAT_ID`.
  Both are required. If exactly one is set, log a warning and disable
  Telegram; never send a half-authenticated request.
- **T2.** Fan-out, not replacement. If `ALERT_WEBHOOK_URL` and the Telegram
  pair are both set, send to both. The webhook contract stays exactly as it
  is. Dedupe is shared: one body reaches each configured sink once per 10
  minutes.
- **T3.** Request: `POST https://api.telegram.org/bot<token>/sendMessage`,
  JSON `{"chat_id": ..., "text": ..., "disable_web_page_preview": true}`.
  Plain text, no parse mode, no Markdown escaping.
- **T4.** Cap `text` at 4096 characters. Alerts are one-liners, but an
  engine-defect line can be long and Telegram rejects the whole request.
- **T5.** Fire-and-forget, 5s timeout, redacted, never fails the caller.
  Never log the URL or the token: the token is part of the path, so a
  `reqwest::Error` display could leak it. Errors stay ignored, as the webhook
  does today.
- **T6.** `alerts::init(webhook, token, chat_id)` arms whichever sinks are
  complete and returns whether any is armed. `armed()` keeps its meaning.
- **T7.** `.env.example` documents both keys. `.env` is not touched; the owner
  fills it.

## Non-goals

- WhatsApp. It needs a Meta app and an approved template, or a Twilio sender.
- A relay, retries, per-sink dedupe, Markdown/HTML formatting.
- A generic provider abstraction for Slack or Discord.

## Constraints

- No new dependencies. `reqwest` already has `rustls-tls` and `json`.
- Tests inline in `src/alerts.rs`; `/tests/` is gitignored.
- The token is a secret: redaction covers `KEY=value`, not a bare token, so
  the code must not log the request URL.

## Acceptance

- Both keys set → one Telegram `sendMessage` per alert body.
- Only one key set → Telegram disabled, warning logged, no request.
- No Telegram keys → behavior identical to today.
- A body over 4096 chars is truncated, not rejected.
- The existing no-sink test still passes.
