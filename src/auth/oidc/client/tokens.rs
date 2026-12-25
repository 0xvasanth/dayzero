//! Getting tokens from the provider.

use std::fmt;

use serde::Deserialize;
use url::form_urlencoded::byte_serialize;

use super::setup::Inner;
use crate::auth::JwtError;
use crate::auth::jwt::key_id;
use crate::auth::oidc::{OidcClient, OidcError};

/// Tokens from the provider. `Debug` hides them.
#[derive(Clone, Deserialize)]
#[non_exhaustive]
pub struct Tokens {
    /// For calling the provider's APIs.
    pub access_token: String,
    /// The signed statement of who the user is.
    pub id_token: Option<String>,
    /// For [`refresh`](OidcClient::refresh). Often sent only when asked for.
    pub refresh_token: Option<String>,
    /// Seconds until the access token expires.
    pub expires_in: Option<u64>,
    /// What was granted, if it differs from what was asked for.
    pub scope: Option<String>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl OidcClient {
    /// Get new tokens. `subject` is the `sub` of the original login: a new ID token
    /// about anyone else is refused.
    ///
    /// If the result has a refresh token, it replaces the old one.
    ///
    /// The result has no ID token if the provider sent none, or if there was no key to check it
    /// with: the provider's keys could not be fetched, or it changed them and the new one is not
    /// known yet. Keep the other tokens all the same: the old refresh token may no longer work.
    pub async fn refresh(&self, refresh_token: &str, subject: &str) -> Result<Tokens, OidcError> {
        let mut tokens = self
            .request_tokens(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ])
            .await?;
        let Some(id_token) = &tokens.id_token else {
            return Ok(tokens);
        };
        match self.check_own_id_token(id_token).await {
            Ok(claims) if claims.sub == subject => {}
            Ok(_) => return Err(OidcError::WrongSubject),
            // Failing here would lose the new refresh token, and with it the user's sign-in.
            Err(error) if had_no_key(&error, id_token) => {
                tracing::warn!(%error, "a refreshed ID token could not be checked, leaving it out");
                tokens.id_token = None;
            }
            Err(error) => return Err(error),
        }
        Ok(tokens)
    }

    pub(super) async fn request_tokens(&self, form: &[(&str, &str)]) -> Result<Tokens, OidcError> {
        #[derive(Deserialize)]
        struct Refusal {
            error: String,
            error_description: Option<String>,
        }

        let Inner {
            config, provider, ..
        } = &*self.inner;
        let methods = &provider.token_endpoint_auth_methods_supported;
        let supports = |name: &str| methods.iter().any(|method| method == name);
        let mut form = form.to_vec();
        // Not retried after a failure: the code may already have been used up.
        let mut request = self.http.post(&provider.token_endpoint);
        if config.client_secret.is_empty() {
            form.push(("client_id", &config.client_id));
        } else if methods.is_empty() || supports("client_secret_basic") {
            let encode = |text: &str| byte_serialize(text.as_bytes()).collect::<String>();
            request = request.basic_auth(encode(&config.client_id), encode(&config.client_secret));
        } else {
            form.push(("client_id", &config.client_id));
            form.push(("client_secret", &config.client_secret));
        }
        let response = request
            .header("accept", "application/json")
            .form(&form)
            .send()
            .await?;
        if response.status().is_client_error() && response.status() != 429 {
            let refusal: Refusal = response.json().await?;
            return Err(refused(
                &refusal.error,
                refusal.error_description.as_deref(),
            ));
        }
        Ok(response.error_for_status()?.json().await?)
    }
}

/// Whether an ID token was refused only because there was no key to check it with. A key can also be
/// unknown because the client may not ask for it yet.
fn had_no_key(error: &OidcError, id_token: &str) -> bool {
    match error {
        OidcError::Http(_)
        | OidcError::NoKeys
        | OidcError::InvalidIdToken(JwtError::UnknownKey) => true,
        // A token without a key ID was tried with every known key. That none of them fits is all
        // that tells a changed key, so it cannot be told from a wrong signature.
        OidcError::InvalidIdToken(JwtError::BadSignature | JwtError::WrongAlgorithm) => {
            matches!(key_id(id_token), Ok(None))
        }
        _ => false,
    }
}

/// The texts come from outside, so they are cut short and stripped of control characters.
pub(super) fn refused(error: &str, description: Option<&str>) -> OidcError {
    let clean = |text: &str, length| -> String {
        text.chars()
            .filter(|c| !c.is_control())
            .take(length)
            .collect()
    };
    OidcError::Refused {
        error: clean(error, 64),
        description: description.map(|text| clean(text, 256)),
    }
}
