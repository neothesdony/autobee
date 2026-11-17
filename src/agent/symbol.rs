//! Symbol normalization and "did you mean" suggestion for exchange tools.
//!
//! The model occasionally passes a symbol that does not exist on the venue
//! (`BTCUSMA` for `BTCUSDT`, `ETH` for `ETHUSDT`). Binance answers with
//! `-1121 Invalid symbol`, which surfaces as an opaque `Internal` error and
//! burns a tool call. Normalize aggressively, then validate against the
//! cached instrument list and reject unknown symbols with an actionable
//! message instead.

/// Trim surrounding/interior whitespace and uppercase.
pub fn normalize_symbol(raw: &str) -> String {
    raw.split_whitespace().collect::<String>().to_uppercase()
}

pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push(
                (prev[j] + 1)
                    .min(cur[j] + 1)
                    .min(prev[j] + usize::from(ca != cb)),
            );
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Closest candidate to `input`, or `None` when nothing is close enough.
///
/// Two acceptance rules, checked in order:
/// 1. `candidate` starts with `input` (and `input` is at least 3 chars) —
///    catches `ETH` -> `ETHUSDT`, which edit distance alone scores too far away.
/// 2. Levenshtein distance <= 2 — catches transpositions and typos like
///    `BTCUSMA` -> `BTCUSDT`.
pub fn suggest_symbol(input: &str, candidates: &[String]) -> Option<String> {
    let mut best: Option<(&String, usize)> = None;
    for candidate in candidates {
        let prefix = input.len() >= 3 && candidate.starts_with(input);
        let dist = levenshtein(input, candidate);
        let score = if prefix { 0 } else { dist };
        if !(prefix || dist <= 2) {
            continue;
        }
        let better = match &best {
            None => true,
            Some((best_candidate, best_score)) => {
                score < *best_score
                    || (score == *best_score && candidate.len() < best_candidate.len())
            }
        };
        if better {
            best = Some((candidate, score));
        }
    }
    best.map(|(candidate, _)| candidate.clone())
}

/// Validate a user/model-supplied symbol against the venue's instrument
/// list, or fail open when the list cannot be fetched.
///
/// Returns the normalized symbol on success. On failure the error message is
/// meant for the model: it names the bad input and the closest valid symbol
/// when one exists.
pub async fn resolve_coin(
    market: Option<&dyn crate::exchange::types::MarketApi>,
    raw: &str,
) -> Result<String, crate::agent::tools::ToolError> {
    use crate::agent::tools::{ToolError, ToolErrorCode};

    let coin = normalize_symbol(raw);
    if coin.is_empty() {
        return Err(ToolError::new(
            ToolErrorCode::BadArgs,
            "coin must not be empty",
        ));
    }
    let Some(market) = market else {
        return Ok(coin);
    };
    match market.instruments().await {
        Ok(instruments) => {
            // An empty list is no signal at all (e.g. an exchangeInfo body
            // that parsed to nothing); rejecting every symbol would wedge
            // the tools, so fail open instead.
            if instruments.is_empty() {
                return Ok(coin);
            }
            if instruments.iter().any(|i| i.symbol == coin) {
                return Ok(coin);
            }
            let candidates: Vec<String> = instruments.into_iter().map(|i| i.symbol).collect();
            let hint = match suggest_symbol(&coin, &candidates) {
                Some(suggestion) => format!("; did you mean \"{suggestion}\"?"),
                None => "; call the universe tool to list valid symbols".to_string(),
            };
            Err(ToolError::new(
                ToolErrorCode::BadArgs,
                format!("unknown symbol \"{coin}\"{hint}"),
            ))
        }
        Err(err) => {
            tracing::warn!(%coin, %err, "instrument list unavailable; passing symbol through unvalidated");
            Ok(coin)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_trims_and_uppercases() {
        assert_eq!(normalize_symbol("  btcusdt\n"), "BTCUSDT");
        assert_eq!(normalize_symbol("BTCUSMA"), "BTCUSMA");
        assert_eq!(normalize_symbol("1000pepeusdt"), "1000PEPEUSDT");
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("BTCUSMA", "BTCUSDT"), 2);
        assert_eq!(levenshtein("ETH", "ETHUSDT"), 4);
        assert_eq!(levenshtein("", ""), 0);
    }

    #[test]
    fn suggests_typo_within_distance_two() {
        let c = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        assert_eq!(suggest_symbol("BTCUSMA", &c).as_deref(), Some("BTCUSDT"));
        assert_eq!(suggest_symbol("BTCUSD", &c).as_deref(), Some("BTCUSDT"));
    }

    #[test]
    fn suggests_prefix_for_short_inputs() {
        let c = vec!["BTCUSDT".to_string(), "ETHUSDT".to_string()];
        assert_eq!(suggest_symbol("ETH", &c).as_deref(), Some("ETHUSDT"));
        assert_eq!(
            suggest_symbol("ASTER", &vec!["ASTERUSDT".to_string()]).as_deref(),
            Some("ASTERUSDT")
        );
    }

    #[test]
    fn no_suggestion_when_nothing_close() {
        let c = vec!["BTCUSDT".to_string()];
        assert_eq!(suggest_symbol("ZZZZZ", &c), None);
        assert_eq!(suggest_symbol("AB", &c), None); // prefix shorter than 3 chars
    }
}
