use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Hex HMAC-SHA256 signature of the exact query string Binance will receive.
pub fn sign(secret: &str, payload: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac accepts any key");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn signed_query(secret: &str, query: &str) -> String {
    format!("{query}&signature={}", sign(secret, query))
}

#[cfg(test)]
mod tests {
    use super::sign;

    #[test]
    fn known_vector() {
        assert_eq!(
            sign("key", "The quick brown fox jumps over the lazy dog"),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn deterministic() {
        assert_eq!(sign("secret", "a=1&b=2"), sign("secret", "a=1&b=2"));
    }
}
