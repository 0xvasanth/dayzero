//! What a token says.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::auth::JwtError;

/// The checked claims of a token.
///
/// `C` is the app's own type. It is read from the whole set of claims, so it may repeat
/// standard ones. Without a type, `custom` is a map of everything.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Claims<C = Map<String, Value>> {
    /// Who the token is about.
    pub sub: String,
    /// Who issued it.
    pub iss: Option<String>,
    /// When it was issued, in seconds since 1970.
    pub iat: Option<u64>,
    /// When it expires, in seconds since 1970.
    pub exp: u64,
    /// The token's own ID, for example to block one token.
    pub jti: Option<String>,
    /// The app's claims.
    pub custom: C,
}

impl<C: DeserializeOwned> Claims<C> {
    pub(in crate::auth) fn from_map(claims: Map<String, Value>) -> Result<Self, JwtError> {
        Ok(Self {
            sub: text_claim(&claims, "sub")?
                .filter(|sub| !sub.is_empty())
                .ok_or_else(|| JwtError::InvalidClaim("sub".into()))?,
            iss: text_claim(&claims, "iss")?,
            iat: time_claim(&claims, "iat")?,
            exp: time_claim(&claims, "exp")?.ok_or_else(|| JwtError::InvalidClaim("exp".into()))?,
            jti: text_claim(&claims, "jti")?,
            custom: C::deserialize(Value::Object(claims))
                .map_err(|_| JwtError::UnexpectedClaims)?,
        })
    }
}

fn text_claim(claims: &Map<String, Value>, name: &str) -> Result<Option<String>, JwtError> {
    match claims.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(JwtError::InvalidClaim(name.into())),
    }
}

/// A time in seconds since 1970. RFC 7519 allows fractions, which are cut off.
pub(in crate::auth) fn time_claim(
    claims: &Map<String, Value>,
    name: &str,
) -> Result<Option<u64>, JwtError> {
    match claims.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .or_else(|| value.as_f64().filter(|t| *t >= 0.0).map(|t| t as u64))
            .map(Some)
            .ok_or_else(|| JwtError::InvalidClaim(name.into())),
    }
}

/// An app's own claims as a JSON object. `()` is an empty one.
pub(in crate::auth) fn claims_object(
    claims: &impl Serialize,
) -> Result<Map<String, Value>, JwtError> {
    match serde_json::to_value(claims) {
        Ok(Value::Object(claims)) => Ok(claims),
        Ok(Value::Null) => Ok(Map::new()),
        _ => Err(JwtError::ClaimsNotAnObject),
    }
}

/// Now, the way tokens count time: in seconds since 1970.
pub(in crate::auth) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}
