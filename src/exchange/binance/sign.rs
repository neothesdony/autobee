use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::pkcs8::DecodePrivateKey as _;
use ed25519_dalek::{Signer as _, SigningKey};
use hmac::{Hmac, Mac};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rsa::pkcs1::DecodeRsaPrivateKey as _;
use rsa::pkcs1v15::SigningKey as RsaSigningKey;
use rsa::sha2::Sha256 as RsaSha256;
use rsa::signature::SignatureEncoding as _;
use sha2::Sha256;
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

/// How a Binance request is signed.
///
/// Binance accepts three key shapes. The classic API key/secret pair uses
/// HMAC-SHA256. A self-generated key is a public/private pair created by the
/// operator: Binance holds the public half, the engine holds the private half,
/// and every request is signed asymmetrically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApiKeyType {
    /// Read the algorithm from the secret. A PEM private key selects Ed25519
    /// or RSA by trying both; any other string is treated as an HMAC secret.
    #[default]
    Auto,
    /// Classic API key/secret pair: HMAC-SHA256, hex encoded.
    Hmac,
    /// Self-generated Ed25519 key: Ed25519, base64 encoded.
    Ed25519,
    /// Self-generated RSA key: RSASSA-PKCS1-v1_5 with SHA-256, base64 encoded.
    Rsa,
}

impl ApiKeyType {
    /// Parse the configured spelling. The comparison is case-insensitive and
    /// tolerates surrounding whitespace so an `.env` value can be written by
    /// hand.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "hmac" => Some(Self::Hmac),
            "ed25519" => Some(Self::Ed25519),
            "rsa" => Some(Self::Rsa),
            _ => None,
        }
    }

    /// The names accepted by [`Self::parse`], for an error message.
    pub const NAMES: &'static str = "auto, hmac, ed25519, rsa";
}

#[derive(Debug, Error)]
pub enum SignError {
    #[error("invalid Ed25519 private key: {0}")]
    Ed25519(String),
    #[error("invalid RSA private key (tried PKCS#8 and PKCS#1): {0}")]
    Rsa(String),
    #[error("unrecognized PEM private key (Ed25519: {ed25519}; RSA: {rsa})")]
    UnrecognizedPem { ed25519: String, rsa: String },
    #[error("signing failed: {0}")]
    Signing(String),
}

enum SignerKind {
    Hmac(Vec<u8>),
    Ed25519(SigningKey),
    Rsa(RsaSigningKey<RsaSha256>),
}

impl SignerKind {
    const fn name(&self) -> &'static str {
        match self {
            Self::Hmac(_) => "hmac",
            Self::Ed25519(_) => "ed25519",
            Self::Rsa(_) => "rsa",
        }
    }
}

/// Holds the private half of a Binance API credential and signs request
/// payloads with it.
///
/// The key is parsed once, when the executor is built, so a malformed PEM
/// fails at boot instead of on the first order that needs it. Signing itself
/// only touches the parsed key.
pub struct RequestSigner {
    kind: SignerKind,
}

impl std::fmt::Debug for RequestSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the key material, only which algorithm was selected.
        f.debug_struct("RequestSigner")
            .field("kind", &self.kind.name())
            .finish()
    }
}

impl RequestSigner {
    /// Build a signer from the configured type and secret.
    ///
    /// In [`ApiKeyType::Auto`], a PEM block is parsed as Ed25519 then RSA, and
    /// anything else is an HMAC secret. A PEM block that parses as neither is
    /// rejected rather than silently downgraded to HMAC.
    pub fn from_type(kind: ApiKeyType, secret: &str) -> Result<Self, SignError> {
        match kind {
            ApiKeyType::Hmac => Ok(Self::hmac(secret)),
            ApiKeyType::Ed25519 => Self::ed25519_pem(secret),
            ApiKeyType::Rsa => Self::rsa_pem(secret),
            ApiKeyType::Auto => {
                if !looks_like_pem(secret) {
                    return Ok(Self::hmac(secret));
                }
                match Self::ed25519_pem(secret) {
                    Ok(signer) => Ok(signer),
                    Err(ed25519) => match Self::rsa_pem(secret) {
                        Ok(signer) => Ok(signer),
                        Err(rsa) => Err(SignError::UnrecognizedPem {
                            ed25519: ed25519.to_string(),
                            rsa: rsa.to_string(),
                        }),
                    },
                }
            }
        }
    }

    /// The classic HMAC-SHA256 signer. Accepts any secret length.
    pub fn hmac(secret: &str) -> Self {
        Self {
            kind: SignerKind::Hmac(secret.as_bytes().to_vec()),
        }
    }

    /// Parse a PKCS#8 PEM Ed25519 private key.
    ///
    /// A PEM pasted through an environment variable often carries literal
    /// `\n` sequences instead of newlines; those are expanded before parsing.
    pub fn ed25519_pem(pem: &str) -> Result<Self, SignError> {
        let pem = normalize_pem(pem);
        let key =
            SigningKey::from_pkcs8_pem(&pem).map_err(|err| SignError::Ed25519(err.to_string()))?;
        Ok(Self {
            kind: SignerKind::Ed25519(key),
        })
    }

    /// Parse an RSA private key in PKCS#8 or PKCS#1 PEM form.
    ///
    /// Binance's key generator emits PKCS#8 (`BEGIN PRIVATE KEY`); PKCS#1
    /// (`BEGIN RSA PRIVATE KEY`) is accepted because older generators emit it.
    pub fn rsa_pem(pem: &str) -> Result<Self, SignError> {
        let pem = normalize_pem(pem);
        let key = match rsa::PrivateKey::from_pkcs8_pem(&pem) {
            Ok(key) => key,
            Err(pkcs8) => rsa::PrivateKey::from_pkcs1_pem(&pem)
                .map_err(|pkcs1| SignError::Rsa(format!("PKCS#8: {pkcs8}; PKCS#1: {pkcs1}")))?,
        };
        Ok(Self {
            kind: SignerKind::Rsa(RsaSigningKey::new(key)),
        })
    }

    /// Sign the exact query string the venue will receive.
    ///
    /// HMAC is hex encoded; Ed25519 and RSA are base64 encoded, which is what
    /// Binance expects from a self-generated key.
    pub fn sign(&self, payload: &str) -> Result<String, SignError> {
        match &self.kind {
            SignerKind::Hmac(secret) => Ok(hmac_hex(secret, payload)),
            SignerKind::Ed25519(key) => {
                let signature = key.sign(payload.as_bytes());
                Ok(BASE64.encode(signature.to_bytes()))
            }
            SignerKind::Rsa(key) => {
                let signature = key
                    .try_sign(payload.as_bytes())
                    .map_err(|err| SignError::Signing(err.to_string()))?;
                Ok(BASE64.encode(signature.to_bytes()))
            }
        }
    }

    /// The selected algorithm, useful in a boot log.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        self.kind.name()
    }
}

/// Hex HMAC-SHA256 signature of the exact query string Binance will receive.
///
/// This is the classic API key/secret path. Self-generated keys use
/// [`RequestSigner`] instead.
pub fn sign(secret: &str, payload: &str) -> String {
    hmac_hex(secret.as_bytes(), payload)
}

/// Append the signature produced by `signer` to `query`.
///
/// A base64 signature can contain `+`, `/` and `=`, so it is percent-encoded
/// before it enters a query string or form body. Binance reads a bare `+` as a
/// space, which would make an Ed25519 or RSA signature fail. Hex HMAC
/// signatures contain nothing to encode, so this is a no-op on the classic
/// path.
pub fn signed_query(signer: &RequestSigner, query: &str) -> Result<String, SignError> {
    let signature = signer.sign(query)?;
    let signature = utf8_percent_encode(&signature, NON_ALPHANUMERIC);
    Ok(format!("{query}&signature={signature}"))
}

fn hmac_hex(secret: &[u8], payload: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac accepts any key");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// True when the value is a PEM block rather than a shared secret.
fn looks_like_pem(secret: &str) -> bool {
    let secret = secret.trim_start();
    secret.starts_with("-----BEGIN") && secret.contains("PRIVATE KEY")
}

/// Turn the one-line form used in `.env` files into a real PEM.
fn normalize_pem(pem: &str) -> String {
    pem.trim().replace("\\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::{ApiKeyType, RequestSigner, sign, signed_query};
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use ed25519_dalek::pkcs8::EncodePrivateKey;
    use ed25519_dalek::{Signature, SigningKey, Verifier as _};
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    use rsa::pkcs1::EncodeRsaPrivateKey as _;
    use rsa::pkcs8::LineEnding;
    use rsa::sha2::Sha256 as RsaSha256;

    #[test]
    fn known_hmac_vector() {
        assert_eq!(
            sign("key", "The quick brown fox jumps over the lazy dog"),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn hmac_is_deterministic() {
        assert_eq!(sign("secret", "a=1&b=2"), sign("secret", "a=1&b=2"));
    }

    #[test]
    fn the_key_type_names_parse_with_case_and_space() {
        assert_eq!(ApiKeyType::parse("auto"), Some(ApiKeyType::Auto));
        assert_eq!(ApiKeyType::parse(" HMAC "), Some(ApiKeyType::Hmac));
        assert_eq!(ApiKeyType::parse("Ed25519"), Some(ApiKeyType::Ed25519));
        assert_eq!(ApiKeyType::parse("rsa"), Some(ApiKeyType::Rsa));
        assert_eq!(ApiKeyType::parse("ecdsa"), None);
    }

    #[test]
    fn auto_detection_keeps_a_shared_secret_on_hmac() {
        let signer = RequestSigner::from_type(ApiKeyType::Auto, "not-a-pem").expect("hmac");
        assert_eq!(signer.kind(), "hmac");
        assert_eq!(signer.sign("a=1").expect("sign"), sign("not-a-pem", "a=1"));
    }

    #[test]
    fn ed25519_pem_is_detected_and_its_base64_signature_verifies() {
        let key = SigningKey::from_bytes(&[7_u8; 32]);
        let pem = key.to_pkcs8_pem(LineEnding::LF).expect("encode");
        let signer = RequestSigner::from_type(ApiKeyType::Auto, &pem).expect("ed25519 pem");
        assert_eq!(signer.kind(), "ed25519");

        let payload = "symbol=BTCUSDT&side=BUY&type=MARKET&timestamp=1";
        let encoded = signer.sign(payload).expect("sign");
        let bytes = BASE64.decode(encoded).expect("base64");
        let signature = Signature::from_slice(&bytes).expect("signature length");
        key.verifying_key()
            .verify(payload.as_bytes(), &signature)
            .expect("signature verifies");
    }

    #[test]
    fn ed25519_pem_accepts_literal_backslash_n() {
        let key = SigningKey::from_bytes(&[9_u8; 32]);
        let pem = key.to_pkcs8_pem(LineEnding::LF).expect("encode");
        let one_line = pem.replace('\n', "\\n");
        let signer = RequestSigner::from_type(ApiKeyType::Ed25519, &one_line).expect("one line");
        assert_eq!(signer.kind(), "ed25519");
    }

    #[test]
    fn rsa_pem_is_detected_and_its_base64_signature_verifies() {
        let mut rng = rand::rng();
        let key = rsa::PrivateKey::new(&mut rng, 2048).expect("rsa key");
        let pem = key.to_pkcs8_pem(LineEnding::LF).expect("encode");
        let signer = RequestSigner::from_type(ApiKeyType::Auto, &pem).expect("rsa pem");
        assert_eq!(signer.kind(), "rsa");

        let payload = "symbol=BTCUSDT&side=BUY&type=MARKET&timestamp=2";
        let encoded = signer.sign(payload).expect("sign");
        let bytes = BASE64.decode(encoded).expect("base64");
        let signature = rsa::pkcs1v15::Signature::try_from(bytes.as_slice()).expect("signature");
        let verifying = rsa::pkcs1v15::VerifyingKey::<RsaSha256>::new(key.to_public_key());
        verifying
            .verify(payload.as_bytes(), &signature)
            .expect("signature verifies");
    }

    #[test]
    fn rsa_pem_accepts_pkcs1() {
        let mut rng = rand::rng();
        let key = rsa::PrivateKey::new(&mut rng, 2048).expect("rsa key");
        let pem = key.to_pkcs1_pem(LineEnding::LF).expect("encode");
        let signer = RequestSigner::from_type(ApiKeyType::Rsa, &pem).expect("pkcs1 pem");
        assert_eq!(signer.kind(), "rsa");
    }

    #[test]
    fn a_pem_that_is_neither_algorithm_is_refused() {
        let err = RequestSigner::from_type(
            ApiKeyType::Auto,
            "-----BEGIN PRIVATE KEY-----\nnot a key\n-----END PRIVATE KEY-----",
        )
        .expect_err("invalid pem");
        assert!(err.to_string().contains("unrecognized"), "{err}");
    }

    #[test]
    fn a_query_carries_the_signature_it_was_given() {
        let signer = RequestSigner::hmac("secret");
        assert_eq!(
            signed_query(&signer, "a=1").expect("sign"),
            format!("a=1&signature={}", sign("secret", "a=1"))
        );
    }

    #[test]
    fn reserved_base64_characters_are_percent_encoded() {
        assert_eq!(
            utf8_percent_encode("a+b/c=", NON_ALPHANUMERIC).to_string(),
            "a%2Bb%2Fc%3D"
        );

        let key = SigningKey::from_bytes(&[13_u8; 32]);
        let pem = key.to_pkcs8_pem(LineEnding::LF).expect("encode");
        let signer = RequestSigner::ed25519_pem(&pem).expect("signer");
        let raw = signer.sign("a=1").expect("sign");
        let expected = utf8_percent_encode(&raw, NON_ALPHANUMERIC).to_string();
        assert_eq!(
            signed_query(&signer, "a=1").expect("signed query"),
            format!("a=1&signature={expected}")
        );
    }
}
