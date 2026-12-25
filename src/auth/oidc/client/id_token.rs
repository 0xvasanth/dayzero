//! Checking who an ID token is about, and that it was made for us.

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::setup::Inner;
use crate::auth::jwt::{Rules, key_id, time_claim, unix_now, verify};
use crate::auth::oidc::jwks::Wanted;
use crate::auth::oidc::recent::is_recent;
use crate::auth::oidc::{OidcClient, OidcError};
use crate::auth::{Claims, JwtError};
use crate::security::constant_time_eq;

/// Seconds of clock difference to a provider that are tolerated.
const LEEWAY_SECS: u64 = 60;

impl OidcClient {
    /// Check an ID token that did not come from [`finish_login`](Self::finish_login),
    /// for example one a mobile app got from the provider and sent along.
    ///
    /// Without a `nonce`, someone who gets hold of an ID token can use it until it
    /// expires. Pass `None` only if none was sent with the login.
    pub async fn verify_id_token<C: DeserializeOwned>(
        &self,
        id_token: &str,
        nonce: Option<&str>,
    ) -> Result<Claims<C>, OidcError> {
        let config = &self.inner.config;
        let audiences: Vec<_> = std::iter::once(&config.client_id)
            .chain(&config.other_client_ids)
            .cloned()
            .collect();
        let claims = self.check_id_token(id_token, &audiences).await?;
        if let Some(nonce) = nonce {
            check_nonce(&claims, nonce)?;
        }
        Ok(Claims::from_map(claims.custom)?)
    }

    /// Check an ID token that we asked for ourselves.
    pub(super) async fn check_own_id_token(&self, id_token: &str) -> Result<Claims, OidcError> {
        let client_id = &self.inner.config.client_id;
        let claims = self
            .check_id_token(id_token, std::slice::from_ref(client_id))
            .await?;
        match claims.custom.get("azp") {
            Some(made_for) if made_for != client_id => Err(JwtError::WrongAudience.into()),
            _ => Ok(claims),
        }
    }

    async fn check_id_token(
        &self,
        id_token: &str,
        audiences: &[String],
    ) -> Result<Claims, OidcError> {
        let Inner { provider, jwks, .. } = &*self.inner;
        let key_id = key_id(id_token)?;
        let wanted = key_id.as_deref().map_or(Wanted::Any, Wanted::Id);
        let keys = jwks.keys(&self.http, wanted).await?;
        let rules = Rules {
            issuers: std::iter::once(&provider.issuer)
                .chain(&provider.other_issuers)
                .cloned()
                .collect(),
            audiences: Some(audiences.to_vec()),
            leeway_secs: LEEWAY_SECS,
        };
        let token = match verify(&keys, id_token, &rules) {
            // Without a key ID, nothing else shows that the provider has changed its key.
            Err(JwtError::BadSignature | JwtError::WrongAlgorithm) if key_id.is_none() => {
                let keys = jwks.keys(&self.http, Wanted::OtherThan(&keys)).await?;
                verify(&keys, id_token, &rules)
            }
            checked => checked,
        }?;
        // Types such as `at+jwt` and `logout+jwt` mark tokens that are not ID tokens.
        if token.typ.contains('+') {
            return Err(JwtError::WrongKind.into());
        }
        let claims: Claims = Claims::from_map(token.claims)?;
        if claims.iat.is_none() {
            return Err(JwtError::InvalidClaim("iat".into()).into());
        }
        if !made_for_us(&claims, audiences) {
            return Err(JwtError::WrongAudience.into());
        }
        Ok(claims)
    }
}

/// Whether the token was issued to one of `our_ids`. If it also names someone else as its
/// audience, that app could pass it on to us, so `azp` has to say that it was made for us.
fn made_for_us(claims: &Claims, our_ids: &[String]) -> bool {
    let is_ours = |id: &Value| our_ids.iter().any(|ours| id == ours);
    let shared = match claims.custom.get("aud") {
        Some(Value::Array(audiences)) => !audiences.iter().all(is_ours),
        _ => false,
    };
    !shared || claims.custom.get("azp").is_some_and(is_ours)
}

pub(super) fn check_nonce(claims: &Claims, expected: &str) -> Result<(), OidcError> {
    match claims.custom.get("nonce").and_then(Value::as_str) {
        Some(nonce) if constant_time_eq(nonce.as_bytes(), expected.as_bytes()) => Ok(()),
        _ => Err(OidcError::WrongNonce),
    }
}

/// Whether the user signed in at the provider at most `max_age` seconds ago, or for the login that
/// `began` then.
pub(super) fn check_age(claims: &Claims, began: u64, max_age: u64) -> Result<(), OidcError> {
    let signed_in = time_claim(&claims.custom, "auth_time")?
        // A time in the future would satisfy every `max_age`.
        .filter(|signed_in| *signed_in <= unix_now() + LEEWAY_SECS)
        .ok_or_else(|| JwtError::InvalidClaim("auth_time".into()))?;
    if !is_recent(signed_in + LEEWAY_SECS, began, max_age) {
        return Err(OidcError::LoginTooOld);
    }
    Ok(())
}
