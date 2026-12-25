//! One login: sending the user away, and what to do when they return.

use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::id_token::{check_age, check_nonce};
use super::setup::Inner;
use super::tokens::refused;
use crate::auth::Claims;
use crate::auth::jwt::unix_now;
use crate::auth::oidc::address::secure_url;
use crate::auth::oidc::random::{random_token, sha256};
use crate::auth::oidc::{OidcClient, OidcError, Tokens};
use crate::security::constant_time_eq;

/// Parameters of the sign-in URL that the client sets and the app may not.
const OWN_PARAMS: [&str; 10] = [
    "response_type",
    "client_id",
    "redirect_uri",
    "scope",
    "state",
    "nonce",
    "code_challenge",
    "code_challenge_method",
    "request",
    "request_uri",
];

/// What must be remembered between sending the user away and their return.
///
/// Keep it in the user's own session, such as an encrypted cookie: it ties the callback
/// to the browser that started the login. It is used up by
/// [`finish_login`](OidcClient::finish_login).
#[derive(Clone, Serialize, Deserialize)]
pub struct PendingLogin {
    issuer: String,
    state: String,
    nonce: String,
    pkce_verifier: String,
    #[serde(default)]
    max_age: Option<u64>,
    /// In seconds since 1970.
    started_at: u64,
}

impl fmt::Debug for PendingLogin {
    /// Hides the secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingLogin")
            .field("issuer", &self.issuer)
            .finish_non_exhaustive()
    }
}

/// The query parameters of the callback.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct LoginCallback {
    /// The state from [`start_login`](OidcClient::start_login).
    pub state: Option<String>,
    /// The code to exchange for tokens.
    pub code: Option<String>,
    /// The provider's name, if it sends one.
    pub iss: Option<String>,
    /// Why there is no code.
    pub error: Option<String>,
    /// More about the error.
    pub error_description: Option<String>,
}

impl fmt::Debug for LoginCallback {
    /// Hides the state and code.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginCallback")
            .field("iss", &self.iss)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// A finished login.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Login<C = Map<String, Value>> {
    /// The checked claims of the ID token. `sub` identifies the user at this provider.
    pub claims: Claims<C>,
    /// For calling the provider's APIs.
    pub tokens: Tokens,
}

impl OidcClient {
    /// Start a login: the URL to send the user to, and what to keep in their session
    /// until they return. State, nonce and PKCE are new and random every time.
    pub fn start_login(&self) -> Result<(String, PendingLogin), OidcError> {
        self.start_login_with(&[])
    }

    /// Like [`start_login`](Self::start_login), with more parameters for the provider,
    /// such as `prompt=select_account`, `login_hint`, or `access_type=offline` to get a
    /// refresh token from Google.
    ///
    /// With `max_age`, a login succeeds only if the provider confirms that the user signed in
    /// there at most that many seconds ago, or for this very login. So `max_age=0` always asks for
    /// a new sign-in.
    pub fn start_login_with(
        &self,
        params: &[(&str, &str)],
    ) -> Result<(String, PendingLogin), OidcError> {
        if let Some((name, _)) = params.iter().find(|(name, _)| OWN_PARAMS.contains(name)) {
            let message = format!("`{name}` is set by the client");
            return Err(OidcError::invalid_config("params", &message));
        }
        let Inner {
            config, provider, ..
        } = &*self.inner;
        let pending = PendingLogin {
            issuer: provider.issuer.clone(),
            state: random_token().ok_or(OidcError::Random)?,
            nonce: random_token().ok_or(OidcError::Random)?,
            pkce_verifier: random_token().ok_or(OidcError::Random)?,
            max_age: max_age(params)?,
            started_at: unix_now(),
        };
        let mut url = secure_url(&provider.authorization_endpoint)
            .map_err(|message| OidcError::InvalidMetadata(message.into()))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &config.redirect_uri)
            .append_pair("scope", &config.scopes)
            .append_pair("state", &pending.state)
            .append_pair("nonce", &pending.nonce)
            .append_pair("code_challenge", &sha256(&pending.pkce_verifier))
            .append_pair("code_challenge_method", "S256")
            .extend_pairs(params);
        Ok((url.into(), pending))
    }

    /// Finish a login: check that the callback belongs to it, exchange the code, and
    /// check the ID token with its nonce. `C` is the app's type for the user's claims.
    pub async fn finish_login<C: DeserializeOwned>(
        &self,
        pending: PendingLogin,
        callback: &LoginCallback,
    ) -> Result<Login<C>, OidcError> {
        let Inner {
            config, provider, ..
        } = &*self.inner;
        // First of all, so that nothing a stranger sends gets any further.
        let state = callback.state.as_deref().unwrap_or_default();
        if !constant_time_eq(state.as_bytes(), pending.state.as_bytes()) {
            return Err(OidcError::WrongState);
        }
        // Mix-up: a hostile provider must not get us to hand it another one's code.
        let named = match &callback.iss {
            Some(iss) => *iss == provider.issuer,
            None => !provider.authorization_response_iss_parameter_supported,
        };
        if pending.issuer != provider.issuer || !named {
            return Err(OidcError::WrongProvider);
        }
        if let Some(error) = &callback.error {
            return Err(refused(error, callback.error_description.as_deref()));
        }
        let code = callback
            .code
            .as_deref()
            .filter(|code| !code.is_empty())
            .ok_or(OidcError::Missing("code"))?;

        let tokens = self
            .request_tokens(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &config.redirect_uri),
                ("code_verifier", &pending.pkce_verifier),
            ])
            .await?;
        let id_token = tokens
            .id_token
            .as_deref()
            .ok_or(OidcError::Missing("ID token"))?;
        let claims = self.check_own_id_token(id_token).await?;
        check_nonce(&claims, &pending.nonce)?;
        if let Some(max_age) = pending.max_age {
            check_age(&claims, pending.started_at, max_age)?;
        }
        Ok(Login {
            claims: Claims::from_map(claims.custom)?,
            tokens,
        })
    }
}

/// The app's `max_age`. It travels through the browser, where the user can remove it, so the
/// answer has to be compared with what was asked for.
fn max_age(params: &[(&str, &str)]) -> Result<Option<u64>, OidcError> {
    params
        .iter()
        .find(|(name, _)| *name == "max_age")
        .map(|(_, seconds)| seconds.parse())
        .transpose()
        .map_err(|_| OidcError::invalid_config("params", "`max_age` must be a number of seconds"))
}
