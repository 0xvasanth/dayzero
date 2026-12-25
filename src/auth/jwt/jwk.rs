//! Public keys as JSON (JWK), the form in which services publish them to each other.

use aws_lc_rs::rsa::PublicEncryptingKey;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ED25519, ParsedPublicKey, RsaPublicKeyComponents,
};
use jsonwebtoken::jwk::{Jwk, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, DecodingKeyKind, EncodingKey};
use serde_json::{Value, json};

use crate::auth::jwt::key::UNUSABLE_KEY;
#[cfg(feature = "oidc")]
use crate::auth::jwt::key::use_aws_lc;
use crate::auth::{JwtError, JwtKey};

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
        let unusable = || JwtError::invalid_key(&id, UNUSABLE_KEY);
        let public = DecodingKey::from_jwk(&jwk).map_err(|_| unusable())?;
        if !can_verify(algorithm, &public) {
            return Err(unusable());
        }
        jwk.common.key_id = Some(id.clone());
        jwk.common.public_key_use = Some(PublicKeyUse::Signature);
        jwk.common.key_algorithm = Some(algorithm.into());
        let jwk = serde_json::to_value(jwk).map_err(|_| unusable())?;
        Ok(Self {
            id,
            algorithm,
            private,
            public,
            jwk: Some(jwk),
        })
    }
}

/// Whether signatures can be checked with a key. jsonwebtoken finds out with the first token only,
/// and then calls the signature wrong. It also tells curves apart by nothing but their length.
fn can_verify(algorithm: Algorithm, key: &DecodingKey) -> bool {
    match (key.kind(), algorithm) {
        (DecodingKeyKind::RsaModulusExponent { n, e }, _) => {
            // The limits for encrypting are those for signatures: 2048 to 8192 bits.
            let key: Result<PublicEncryptingKey, _> = RsaPublicKeyComponents { n, e }.try_into();
            key.is_ok()
        }
        (DecodingKeyKind::SecretOrDer(key), Algorithm::EdDSA) => {
            ParsedPublicKey::new(&ED25519, key).is_ok()
        }
        (DecodingKeyKind::SecretOrDer(key), _) => {
            ParsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key).is_ok()
        }
    }
}
