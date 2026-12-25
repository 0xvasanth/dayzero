//! One key, read from a secret or a PEM file.

use std::fmt;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use jsonwebtoken::jwk::Jwk;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey};
use serde_json::Value;

use crate::auth::JwtError;

const MIN_SECRET_LEN: usize = 32;
/// What is wrong with a key that signatures cannot be made or checked with.
pub(super) const UNUSABLE_KEY: &str =
    "it is damaged, or not supported: use RSA of 2048 to 8192 bits, P-256 or Ed25519";
const PEM_START: &str = "-----BEGIN";
/// The field that every key in JSON (JWK) has. A `\` may stand in front of the second quote.
const JWK_TYPE: &str = "\"kty";

/// A key for signing or verifying tokens, with the one algorithm it may be used for.
///
/// A token's own header never chooses the algorithm. The key is hidden in `Debug`.
#[derive(Clone)]
pub struct JwtKey {
    pub(super) id: String,
    pub(super) algorithm: Algorithm,
    pub(super) private: Option<EncodingKey>,
    pub(super) public: DecodingKey,
    /// The public half for a JWKS. `None` for a shared secret, which must never be shown.
    pub(super) jwk: Option<Value>,
}

impl JwtKey {
    /// An HS256 key from a shared secret of at least 32 random bytes.
    pub fn from_secret(id: impl Into<String>, secret: &[u8]) -> Result<Self, JwtError> {
        let id = checked_id(id.into())?;
        if secret.len() < MIN_SECRET_LEN {
            let message = "a secret must be at least 32 bytes";
            return Err(JwtError::invalid_key(&id, message));
        }
        // Everyone may know a public key, so as a secret it would let everyone sign.
        if contains(secret, PEM_START) {
            let message = "this is a PEM key, not a shared secret";
            return Err(JwtError::invalid_key(&id, message));
        }
        if contains(secret, JWK_TYPE) {
            let message = "this is a key in JSON (JWK): give its PEM, or only the shared secret";
            return Err(JwtError::invalid_key(&id, message));
        }
        use_aws_lc();
        let unusable = |_| JwtError::invalid_key(&id, "the secret is not usable");
        let private = EncodingKey::from_secret(secret).map_err(unusable)?;
        let public = DecodingKey::from_secret(secret).map_err(unusable)?;
        Ok(Self {
            id,
            algorithm: Algorithm::HS256,
            private: Some(private),
            public,
            jwk: None,
        })
    }

    /// A signing key from a PKCS#8 PEM private key: RSA of 2048 to 8192 bits (RS256),
    /// P-256 (ES256) or Ed25519 (EdDSA). Any other key is refused here.
    ///
    /// `openssl genpkey -algorithm ed25519` makes one, and so does
    /// `openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256`.
    pub fn from_private_pem(id: impl Into<String>, pem: &str) -> Result<Self, JwtError> {
        let (id, pem) = (checked_id(id.into())?, pem.trim().as_bytes());
        let (algorithm, private) = EncodingKey::from_rsa_pem(pem)
            .map(|key| (Algorithm::RS256, key))
            .or_else(|_| EncodingKey::from_ec_pem(pem).map(|key| (Algorithm::ES256, key)))
            .or_else(|_| EncodingKey::from_ed_pem(pem).map(|key| (Algorithm::EdDSA, key)))
            .map_err(|_| {
                let message = "expected a PKCS#8 PEM private key, as `openssl genpkey` writes: \
                               RSA of 2048 to 8192 bits, P-256 or Ed25519";
                JwtError::invalid_key(&id, message)
            })?;
        Self::from_private(id, algorithm, private)
    }

    /// A key that only verifies, from a PEM public key of the same types.
    pub fn from_public_pem(id: impl Into<String>, pem: &str) -> Result<Self, JwtError> {
        let (id, pem) = (checked_id(id.into())?, pem.trim().as_bytes());
        // The `from_*_pem` functions of jsonwebtoken also take a private key's PEM.
        if contains(pem, "PRIVATE KEY") {
            let message = "this is a private key, not a public one";
            return Err(JwtError::invalid_key(&id, message));
        }
        let (algorithm, public) = DecodingKey::from_rsa_pem(pem)
            .map(|key| (Algorithm::RS256, key))
            .or_else(|_| DecodingKey::from_ec_pem(pem).map(|key| (Algorithm::ES256, key)))
            .or_else(|_| DecodingKey::from_ed_pem(pem).map(|key| (Algorithm::EdDSA, key)))
            .map_err(|_| {
                let message =
                    "expected a PEM public key: RSA of 2048 to 8192 bits, P-256 or Ed25519";
                JwtError::invalid_key(&id, message)
            })?;
        use_aws_lc();
        let jwk = Jwk::from_decoding_key(&public, Some(algorithm))
            .map_err(|_| JwtError::invalid_key(&id, UNUSABLE_KEY))?;
        Self::from_jwk(id, algorithm, jwk, None)
    }

    /// A new random ES256 key that exists only in this process: every token becomes
    /// invalid on restart. For tests and local use.
    pub fn generate(id: impl Into<String>) -> Result<Self, JwtError> {
        let id = checked_id(id.into())?;
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| JwtError::invalid_key(&id, "no key could be generated"))?;
        let private = EncodingKey::from_ec_der(pkcs8.as_ref());
        Self::from_private(id, Algorithm::ES256, private)
    }

    /// A key as it stands in a setting: a PEM if there is one in it, otherwise a secret.
    ///
    /// Environment files may put quotes around a PEM and write its line breaks as `\n`.
    pub(super) fn from_text(id: &str, text: &str) -> Result<Self, JwtError> {
        let Some(start) = text.find(PEM_START) else {
            return Self::from_secret(id, text.as_bytes());
        };
        let pem = text[start..].replace("\\n", "\n");
        if pem.contains("PRIVATE KEY") {
            Self::from_private_pem(id, &pem)
        } else {
            Self::from_public_pem(id, &pem)
        }
    }

    /// The key's ID, the `kid` of its tokens.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The JWT name of the key's algorithm, such as `ES256`.
    pub fn algorithm(&self) -> &'static str {
        algorithm_name(self.algorithm)
    }

    #[cfg(feature = "oidc")]
    pub(in crate::auth) fn is_secret(&self) -> bool {
        self.jwk.is_none()
    }

    fn from_private(
        id: String,
        algorithm: Algorithm,
        private: EncodingKey,
    ) -> Result<Self, JwtError> {
        use_aws_lc();
        let jwk = Jwk::from_encoding_key(&private, algorithm)
            .map_err(|_| JwtError::invalid_key(&id, UNUSABLE_KEY))?;
        Self::from_jwk(id, algorithm, jwk, Some(private))
    }
}

impl fmt::Debug for JwtKey {
    /// Shows only the ID and algorithm.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwtKey")
            .field("id", &self.id)
            .field("algorithm", &self.algorithm())
            .finish_non_exhaustive()
    }
}

pub(super) fn algorithm_name(algorithm: Algorithm) -> &'static str {
    match algorithm {
        Algorithm::HS256 => "HS256",
        Algorithm::ES256 => "ES256",
        Algorithm::EdDSA => "EdDSA",
        // No constructor makes a key with any other.
        _ => "RS256",
    }
}

fn checked_id(id: String) -> Result<String, JwtError> {
    if (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_graphic()) {
        return Ok(id);
    }
    // It may be a key passed in the wrong place, so it is not quoted.
    let message = "an ID must be 1 to 128 printable ASCII characters without spaces";
    Err(JwtError::invalid_key("", message))
}

fn contains(text: &[u8], part: &str) -> bool {
    text.windows(part.len())
        .any(|window| window == part.as_bytes())
}

/// Choose AWS-LC for jsonwebtoken. Without this it panics if the app's own dependencies
/// turn on its other backend too. An app that already chose one keeps it.
pub(super) fn use_aws_lc() {
    let _ = jsonwebtoken::crypto::aws_lc::DEFAULT_PROVIDER.install_default();
}
