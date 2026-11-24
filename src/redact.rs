//! Scrub secrets before anything is persisted or broadcast.
//!
//! Model output is untrusted and config values can leak into prompts. Every
//! string written to the journal or sent over SSE goes through `redact`.

const SECRET_KEYS: &[&str] = &[
    "API_KEY",
    "API_SECRET",
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "LIVE_ACK",
    "AGENT_LIVE_ACK",
];

/// Replace the value half of obvious `KEY=value` secrets with `***`.
///
/// The key is the token immediately before the `=`, never the whole line
/// prefix: an archived record is one long JSON line, and treating everything
/// before its first `=` as the key truncated every line whose prefix happened
/// to contain a word like `tokens`.
pub fn redact(input: &str) -> String {
    input
        .lines()
        .map(redact_inline)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scrub a `KEY=value` pair that appears anywhere in a line of prose, not
/// only at the start of a line. A model quoting its own environment puts the
/// secret mid-sentence, and a line-anchored rule misses every one of them.
pub fn redact_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(eq) = rest.find('=') {
        // Walk back over the key: it runs to the nearest delimiter.
        let head = &rest[..eq];
        let key_start = head
            .char_indices()
            .rev()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
            // `char_indices` yields byte offsets: advance by the delimiter's
            // UTF-8 length, never by one byte, or a `×`/`÷`/`—` in the prose
            // splits the key mid-character and the slice below panics.
            .map_or(0, |(i, c)| i + c.len_utf8());
        let key = &rest[key_start..eq];
        if key.is_empty() {
            out.push_str(&rest[..=eq]);
            rest = &rest[eq + 1..];
            continue;
        }
        let key_upper = key.to_ascii_uppercase();
        if !SECRET_KEYS.iter().any(|k| key_upper.contains(k)) {
            out.push_str(&rest[..=eq]);
            rest = &rest[eq + 1..];
            continue;
        }
        // The value runs to the next whitespace.
        let value_end = rest[eq + 1..]
            .find(char::is_whitespace)
            .map_or(rest.len(), |i| eq + 1 + i);
        out.push_str(&rest[..=eq]);
        out.push_str("***");
        rest = &rest[value_end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{redact, redact_inline};

    #[test]
    fn hides_secret_values() {
        let out = redact("QUEEN_BINANCE_API_KEY=abc123\nprice=42");
        assert!(!out.contains("abc123"));
        assert!(out.contains("QUEEN_BINANCE_API_KEY=***"));
        assert!(out.contains("price=42"));
    }

    #[test]
    fn hides_a_secret_quoted_inside_prose() {
        // A model quoting its own environment puts the secret mid-sentence.
        let out = redact("I was given QUEEN_BINANCE_API_KEY=abc123 to trade with");
        assert!(!out.contains("abc123"), "got: {out}");
        assert!(out.contains("QUEEN_BINANCE_API_KEY=***"));
    }

    #[test]
    fn inline_scrub_leaves_ordinary_text_alone() {
        let out = redact_inline("price=42 and size_usd=100 and 2+2=4");
        assert_eq!(out, "price=42 and size_usd=100 and 2+2=4");
    }

    #[test]
    fn inline_scrub_redacts_each_secret_once() {
        let out = redact_inline("TOKEN=aaa PASSWORD=bbb");
        assert!(!out.contains("aaa"));
        assert!(!out.contains("bbb"));
        assert_eq!(out, "TOKEN=*** PASSWORD=***");
    }

    #[test]
    fn a_long_json_line_is_not_truncated_at_the_first_equals() {
        let line = r#"{"spend_tokens":553503,"recent_activity":[{"text":"opportunity=0.10 confidence=0.63 flags=[]"}],"equity":"497.09"}"#;
        let out = redact(line);
        assert_eq!(out, line, "a non-secret = must not cut the record");
        serde_json::from_str::<serde_json::Value>(&out).expect("the redacted line is still JSON");
    }

    #[test]
    fn a_multibyte_delimiter_before_a_key_does_not_panic() {
        // The playbook and the model both write `2×ATR`, `1% × equity ÷ stop`.
        // rfind returns a byte index, so walking back over a multi-byte
        // delimiter must advance by its UTF-8 length, not by one byte.
        let line = "risk at the stop 1%×equity=371.85 and 2×ATR=0.47";
        let out = redact_inline(line);
        assert_eq!(out, line, "no secret here, so the line survives intact");
    }

    #[test]
    fn a_secret_after_a_multibyte_delimiter_is_still_scrubbed() {
        let out = redact_inline("queue×API_KEY=abc123 end");
        assert!(!out.contains("abc123"), "got: {out}");
        assert!(out.contains("API_KEY=***"), "got: {out}");
    }

    #[test]
    fn a_secret_inside_json_is_scrubbed_and_the_rest_survives() {
        let line = r#"{"note":"QUEEN_BINANCE_API_KEY=abc123 price=42","equity":"497.09"}"#;
        let out = redact(line);
        assert!(!out.contains("abc123"), "the secret is gone: {out}");
        assert!(
            out.contains(r#""equity":"497.09""#),
            "the record survives: {out}"
        );
    }
}
