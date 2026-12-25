//! Checking a token: its signature, its times, and who made it for whom.

use jsonwebtoken::Validation;
use serde_json::{Map, Value};

use crate::auth::{JwtError, JwtKey};

/// Far above any real token, and low enough that parsing one costs nothing.
const MAX_TOKEN_LEN: usize = 16 * 1024;

/// What a token must say to be accepted.
pub(in crate::auth) struct Rules {
    /// Accepted issuers. Empty means any.
    pub issuers: Vec<String>,
    /// The token must name one of these. `None` means any.
    pub audiences: Option<Vec<String>>,
    pub leeway_secs: u64,
}

/// A token whose signature and standard claims have been checked.
pub(in crate::auth) struct Verified {
    pub typ: String,
    pub claims: Map<String, Value>,
}

/// Check `token` against the keys its header may name. A token without a key ID is
/// tried against each. Every key is used with its own algorithm only.
pub(in crate::auth) fn verify(
    keys: &[JwtKey],
    token: &str,
    rules: &Rules,
) -> Result<Verified, JwtError> {
    let key_id = key_id(token)?;
    let mut failure = JwtError::UnknownKey;
    for key in keys
        .iter()
        .filter(|key| key_id.as_ref().is_none_or(|id| *id == key.id))
    {
        match verify_with(key, token, rules) {
            Err(error @ (JwtError::BadSignature | JwtError::WrongAlgorithm)) => {
                // With several candidates, a wrong signature says more.
                if failure != JwtError::BadSignature {
                    failure = error;
                }
            }
            outcome => return outcome,
        }
    }
    Err(failure)
}

/// The key ID a token claims, unverified.
pub(in crate::auth) fn key_id(token: &str) -> Result<Option<String>, JwtError> {
    if token.len() > MAX_TOKEN_LEN {
        return Err(JwtError::Malformed);
    }
    let header = jsonwebtoken::decode_header(token).map_err(|_| JwtError::Malformed)?;
    Ok(header.kid)
}

fn verify_with(key: &JwtKey, token: &str, rules: &Rules) -> Result<Verified, JwtError> {
    let mut validation = Validation::new(key.algorithm);
    validation.leeway = rules.leeway_secs;
    validation.validate_nbf = true;
    let mut required = vec!["exp", "sub"];
    if !rules.issuers.is_empty() {
        validation.set_issuer(&rules.issuers);
        required.push("iss");
    }
    match &rules.audiences {
        Some(audiences) => {
            validation.set_audience(audiences);
            required.push("aud");
        }
        None => validation.validate_aud = false,
    }
    validation.set_required_spec_claims(&required);
    let token = jsonwebtoken::decode::<Map<String, Value>>(token, &key.public, &validation)
        .map_err(|error| JwtError::from_verification(&error))?;
    Ok(Verified {
        typ: token.header.typ.unwrap_or_default(),
        claims: token.claims,
    })
}
