//! Writing and signing a token.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

use crate::auth::{JwtError, JwtKey};

impl JwtKey {
    /// A finished token of the kind `typ`.
    pub(super) fn sign(&self, typ: &str, claims: Map<String, Value>) -> Result<String, JwtError> {
        let unsigned = unsigned_token(typ, self, claims);
        let signature = self.sign_bytes(unsigned.as_bytes())?;
        Ok(signed_token(&unsigned, &signature))
    }

    /// The raw signature of `message`, in the form tokens use.
    pub(in crate::auth) fn sign_bytes(&self, message: &[u8]) -> Result<Vec<u8>, JwtError> {
        let private = self.private.as_ref().ok_or(JwtError::CannotSign)?;
        let encoded = jsonwebtoken::crypto::sign(message, private, self.algorithm)
            .map_err(|_| JwtError::Signing)?;
        URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| JwtError::Signing)
    }
}

/// The part of a token that gets signed. It names `key`, which need not have a private half.
pub(in crate::auth) fn unsigned_token(
    typ: &str,
    key: &JwtKey,
    claims: Map<String, Value>,
) -> String {
    let encode = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let header = json!({ "typ": typ, "alg": key.algorithm(), "kid": key.id() });
    format!("{}.{}", encode(header), encode(Value::Object(claims)))
}

pub(in crate::auth) fn signed_token(unsigned: &str, signature: &[u8]) -> String {
    format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature))
}
