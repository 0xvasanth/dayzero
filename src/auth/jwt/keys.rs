//! Several keys at once, so that a key can be replaced without an outage.

use serde_json::Value;

use crate::auth::jwt::jwk::jwks;
use crate::auth::{JwtError, JwtKey};

/// Signs with one active key and verifies with any key it knows.
///
/// To rotate asymmetric keys, first add the new key with
/// [`with_previous`](Self::with_previous) so that other services learn it from the
/// JWKS. Then make it the active key and keep the old one until its last token expired.
#[derive(Debug, Clone)]
pub struct JwtKeys {
    // The first is the active one.
    keys: Vec<JwtKey>,
}

impl JwtKeys {
    /// Keys that sign and verify with `active`.
    pub fn new(active: JwtKey) -> Self {
        Self { keys: vec![active] }
    }

    /// Adds a key that is only used to verify. Fails if its ID is already taken.
    pub fn with_previous(mut self, key: JwtKey) -> Result<Self, JwtError> {
        if self.keys.iter().any(|known| known.id() == key.id()) {
            return Err(JwtError::invalid_key(key.id(), "its ID is used twice"));
        }
        self.keys.push(key);
        Ok(self)
    }

    /// The public keys as a JWKS document, for `/.well-known/jwks.json`. Shared secrets
    /// are left out.
    pub fn jwks(&self) -> Value {
        jwks(&self.keys)
    }

    pub(super) fn active(&self) -> &JwtKey {
        // `new` puts one in and nothing takes any out.
        &self.keys[0]
    }

    pub(in crate::auth) fn all(&self) -> &[JwtKey] {
        &self.keys
    }
}

impl From<JwtKey> for JwtKeys {
    fn from(key: JwtKey) -> Self {
        Self::new(key)
    }
}
