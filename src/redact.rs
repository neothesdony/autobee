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
            let trimmed = line.trim_start();
            let upper = trimmed.to_ascii_uppercase();
            if SECRET_KEYS.iter().any(|k| upper.starts_with(k) && upper.contains('=')) {
                if let Some((key, _)) = line.split_once('=') {
                    return format!("{key}=***");
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn hides_secret_values() {
        let out = redact("QUEEN_BINANCE_API_KEY=abc123\nprice=42");
        assert!(!out.contains("abc123"));
        assert!(out.contains("QUEEN_BINANCE_API_KEY=***"));
        assert!(out.contains("price=42"));
    }
}
