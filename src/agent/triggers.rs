use rust_decimal::Decimal;
use rust_decimal::prelude::Signed;

pub use crate::market::indicators::atr;

/// ATR multiple move since the last thought.
pub fn moved(prev: Decimal, now: Decimal, atr: Decimal, multiple: f64) -> bool {
    if atr.is_zero() {
        return false;
    }
    let threshold = atr * Decimal::try_from(multiple).unwrap_or(Decimal::ONE);
    (now - prev).abs() >= threshold
}

/// Mark is within `multiple` ATR of the stop.
pub fn stop_near(mark: Decimal, stop: Decimal, atr: Decimal, multiple: f64) -> bool {
    if atr.is_zero() {
        return false;
    }
    let threshold = atr * Decimal::try_from(multiple).unwrap_or(Decimal::ONE);
    (mark - stop).abs() <= threshold
}

pub fn funding_flipped(prev: Decimal, now: Decimal) -> bool {
    !now.is_zero() && prev.signum() != now.signum()
}

/// Terms that mark a headline as an event rather than commentary.
///
/// The news trigger used to fire on any change of `(item count, lead title)`,
/// which with eleven feeds and a 15-minute cache is every refresh: the trigger
/// was a refresh timer with a market-decision on the end. A cycle is worth
/// paying for when an asset or its venue has actually done something, so the
/// gate is a small set of integrity and regulatory events. Analysis, price
/// recaps and flow stories are deliberately absent: the 15m close covers
/// those.
///
/// Matching is case-insensitive and substring-based on whole phrases, because
/// the short words that would otherwise match (`ban` in `bank`, `war` in
/// `warning`) are exactly the ones that misfire.
const MATERIAL_TERMS: &[&str] = &[
    "hack",
    "exploit",
    "breach",
    "drained",
    "stolen",
    "theft",
    "rug pull",
    "halt",
    "suspend",
    "delist",
    "bankrupt",
    "insolven",
    "default",
    "outage",
    "shutdown",
    "emergency",
    "depeg",
    "freeze",
    "frozen",
    "seized",
    "sanction",
    "lawsuit",
    "sec charges",
    "approv",
    "reject",
    " war ",
];

/// True when a headline names an event that can move a coin inside a bar.
pub fn material_headline(title: &str) -> bool {
    let text = format!(" {} ", title.to_ascii_lowercase());
    MATERIAL_TERMS.iter().any(|term| text.contains(term))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integrity_event_is_material() {
        for title in [
            "Exchange halts withdrawals after exploit drains $40M",
            "SEC charges market maker over wash trading",
            "Token delisted from Binance after breach",
            "Stablecoin depegs as issuer freezes accounts",
            "Court sanctions exchange in landmark ruling",
            "ETF approval sends token higher",
        ] {
            assert!(material_headline(title), "{title}");
        }
    }

    #[test]
    fn commentary_and_recaps_are_not_material() {
        for title in [
            "Bitcoin price analysis: BTC at a breaking point",
            "Why Alibaba stock is crashing before earnings",
            "Bitcoin ETFs lose $240M as CryptoQuant flags bearish phase",
            "Analyst warns of a warning sign in the funding rate",
            "Ripple reclaims $1 as Bitcoin remains under $65K",
            "Trader turns $100 into $2M on a new memecoin",
        ] {
            assert!(!material_headline(title), "{title}");
        }
    }

    #[test]
    fn short_terms_do_not_match_inside_unrelated_words() {
        assert!(!material_headline("Bank stocks rally"));
        assert!(!material_headline("A warning for holders"));
    }
}
