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
pub fn redact(input: &str) -> String {
    input
        .lines()
        .map(|line| {
            if let Some((key, _)) = line.split_once('=') {
                let key_upper = key.trim().to_ascii_uppercase();
                if SECRET_KEYS.iter().any(|k| key_upper.contains(k)) {
                    return format!("{key}=***");
                }
            }
            // A secret can also sit mid-sentence, e.g. a model quoting the
            // environment it was handed.
            redact_inline(line)
        })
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
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |i| i + 1);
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
}
