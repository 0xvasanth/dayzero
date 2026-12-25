//! Public keys as JSON (JWK), the form in which services publish them to each other.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::{Jwk, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey};
use serde_json::{Value, json};

#[cfg(feature = "oidc")]
use crate::auth::jwt::key::use_aws_lc;
use crate::auth::{JwtError, JwtKey};

const MIN_RSA_BYTES: usize = 2048 / 8;

/// The JWKS document with the public half of each key. Shared secrets are left out.
pub(in crate::auth) fn jwks(keys: &[JwtKey]) -> Value {
    let keys: Vec<_> = keys.iter().filter_map(|key| key.jwk.as_ref()).collect();
    json!({ "keys": keys })
}

impl JwtKey {
    /// A verification key published by someone else. `None` if it is not one we use.
    #[cfg(feature = "oidc")]
    pub(in crate::auth) fn from_published(jwk: &Value) -> Option<Self> {
        let algorithm = match (jwk["kty"].as_str()?, jwk["crv"].as_str()) {
            ("RSA", _) => Algorithm::RS256,
            ("EC", Some("P-256")) => Algorithm::ES256,
            ("OKP", Some("Ed25519")) => Algorithm::EdDSA,
            _ => return None,
        };
        // A key published for encryption or another algorithm must not verify tokens.
        let other_use = jwk["use"].as_str().is_some_and(|usage| usage != "sig");
        let other_algorithm = jwk["alg"].as_str().is_some_and(|alg| {
            alg != super::key::algorithm_name(algorithm)
                && !(alg == "Ed25519" && algorithm == Algorithm::EdDSA)
        });
        if other_use || other_algorithm {
            return None;
        }
        // Only the key itself matters. Fields we do not know must not stop it loading.
        let bare = Value::Object(
            ["kty", "crv", "n", "e", "x", "y"]
                .into_iter()
                .filter_map(|name| Some((name.to_owned(), jwk.get(name)?.clone())))
                .collect(),
        );
        let id = jwk["kid"].as_str().unwrap_or_default().to_owned();
        // An app that only signs users in makes no other key.
        use_aws_lc();
        Self::from_jwk(id, algorithm, serde_json::from_value(bare).ok()?, None).ok()
    }

    /// A key from its public half, with the private half if there is one.
    pub(super) fn from_jwk(
        id: String,
        algorithm: Algorithm,
        mut jwk: Jwk,
        private: Option<EncodingKey>,
    ) -> Result<Self, JwtError> {
        let damaged = || JwtError::invalid_key(&id, "the public key is damaged");
        let public = DecodingKey::from_jwk(&jwk).map_err(|_| damaged())?;
        jwk.common.key_id = Some(id.clone());
        jwk.common.public_key_use = Some(PublicKeyUse::Signature);
        jwk.common.key_algorithm = Some(algorithm.into());
        let jwk = serde_json::to_value(jwk).map_err(|_| damaged())?;
        if algorithm == Algorithm::RS256 && rsa_bytes(&jwk).ok_or_else(damaged)? < MIN_RSA_BYTES {
            let message = "an RSA key must have at least 2048 bits";
            return Err(JwtError::invalid_key(&id, message));
        }
        Ok(Self {
            id,
            algorithm,
            private,
            public,
            jwk: Some(jwk),
        })
    }
}

/// The length of an RSA key, without leading zeros.
fn rsa_bytes(jwk: &Value) -> Option<usize> {
    let modulus = URL_SAFE_NO_PAD.decode(jwk["n"].as_str()?).ok()?;
    Some(modulus.iter().skip_while(|byte| **byte == 0).count())
}
