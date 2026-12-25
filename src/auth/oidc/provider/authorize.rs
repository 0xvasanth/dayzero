//! Sending a user back to the client, with a code or without.

use super::clients::RegisteredClient;
use super::error::{AuthorizeError, OAuthError, ProviderError};
use super::grants::Grant;
use super::pkce::is_pkce_text;
use super::request::check_authorize;
use super::scopes::OPENID;
use super::store::store_key;
use super::types::{AuthorizeParams, AuthorizeRequest, Denial, SignedInUser};
use crate::auth::jwt::unix_now;
use crate::auth::oidc::Provider;
use crate::auth::oidc::address::parse_redirect_uri;
use crate::auth::oidc::random::random_token;
use crate::auth::oidc::recent::is_recent;

/// How far ahead the clock of the machine that signed the user in may be, in seconds.
const CLOCK_DIFFERENCE_SECS: u64 = 60;

/// Claims that the provider sets. An app's value could forge a login or widen a token.
const RESERVED_CLAIMS: [&str; 13] = [
    "iss",
    "sub",
    "aud",
    "exp",
    "iat",
    "nbf",
    "jti",
    "nonce",
    "auth_time",
    "azp",
    "at_hash",
    "c_hash",
    "sid",
];

impl Provider {
    /// Check an authorization request. If it is good, sign the user in, ask for their
    /// consent, and call [`approve`](Self::approve) or [`deny`](Self::deny).
    pub async fn authorize(
        &self,
        params: &AuthorizeParams,
    ) -> Result<AuthorizeRequest, AuthorizeError> {
        // Until the client and its redirect URI are known to be real, sending the user
        // there would make us an open redirector.
        let show =
            |description| AuthorizeError::Show(OAuthError::new("invalid_request", description));
        let client_id = params.client_id.as_deref().unwrap_or_default();
        let client = self
            .find_client(client_id)
            .await
            .map_err(|error| AuthorizeError::Show(error.into()))?
            .ok_or_else(|| show("unknown client_id"))?;
        let redirect_uri = params.redirect_uri.as_deref().unwrap_or_default();
        if !client.allows_redirect(redirect_uri) {
            return Err(show("redirect_uri is not registered for this client"));
        }
        check_authorize(params, &client).map_err(|error| {
            let state = params.state.as_deref();
            self.redirect(
                redirect_uri,
                state,
                &[
                    ("error", error.error),
                    ("error_description", error.error_description),
                ],
            )
            .map_or_else(
                |_| show("redirect_uri is not usable"),
                AuthorizeError::Redirect,
            )
        })
    }

    /// Let the client know who the user is: returns the URL to redirect them to.
    ///
    /// Call this only for a user who signed in during this session and agreed. If the client asked
    /// for a more recent sign-in with `max_age`, this fails with
    /// [`LoginTooOld`](ProviderError::LoginTooOld). Have the user sign in again then, and approve
    /// the same request: even with `max_age=0`, a sign-in made for it counts for ten minutes.
    pub async fn approve(
        &self,
        request: &AuthorizeRequest,
        user: SignedInUser,
    ) -> Result<String, ProviderError> {
        // The request was out of our hands while the user signed in.
        let client = self.checked_client(request).await?;
        if !request.scopes.iter().any(|scope| scope == OPENID)
            || !request
                .scopes
                .iter()
                .all(|scope| client.allows_scope(scope))
            || !is_pkce_text(&request.code_challenge)
        {
            return Err(ProviderError::InvalidRequest);
        }
        let SignedInUser {
            subject,
            claims,
            auth_time,
        } = user;
        if subject.is_empty() || subject.len() > 255 || !subject.is_ascii() {
            let message = "the subject must be 1 to 255 ASCII characters";
            return Err(ProviderError::InvalidUser(message));
        }
        if let Some(name) = RESERVED_CLAIMS
            .iter()
            .find(|name| claims.contains_key(**name))
        {
            return Err(ProviderError::ReservedClaim((*name).into()));
        }
        let now = unix_now();
        // A time in the future, such as one in milliseconds, would satisfy every `max_age`.
        if auth_time.is_some_and(|signed_in| signed_in > now + CLOCK_DIFFERENCE_SECS) {
            let message = "`signed_in_at` is in the future; it takes seconds since 1970";
            return Err(ProviderError::InvalidUser(message));
        }
        if let Some(max_age) = request.max_age {
            let signed_in = auth_time.ok_or(ProviderError::InvalidUser(
                "the client set `max_age`, so call `signed_in_at`",
            ))?;
            if !is_recent(signed_in, request.began_at, max_age) {
                return Err(ProviderError::LoginTooOld);
            }
        }

        let code = random_token().ok_or(ProviderError::Random)?;
        let ttl = self.inner.config.code_ttl_secs;
        let grant = Grant {
            id: random_token().ok_or(ProviderError::Random)?,
            client_id: request.client_id.clone(),
            subject,
            claims,
            scopes: request.scopes.clone(),
            redirect_uri: request.redirect_uri.clone(),
            code_challenge: request.code_challenge.clone(),
            nonce: request.nonce.clone(),
            auth_time,
            expires_at: now + ttl,
        };
        self.save(&store_key("code", &code), &grant, ttl).await?;
        self.redirect(
            &request.redirect_uri,
            request.state.as_deref(),
            &[("code", &code)],
        )
    }

    /// Send the user back without a code: returns the URL to redirect them to.
    pub async fn deny(
        &self,
        request: &AuthorizeRequest,
        denial: Denial,
    ) -> Result<String, ProviderError> {
        self.checked_client(request).await?;
        let error = match denial {
            Denial::AccessDenied => "access_denied",
            Denial::LoginRequired => "login_required",
            Denial::ConsentRequired => "consent_required",
            Denial::InteractionRequired => "interaction_required",
        };
        self.redirect(
            &request.redirect_uri,
            request.state.as_deref(),
            &[("error", error)],
        )
    }

    async fn checked_client(
        &self,
        request: &AuthorizeRequest,
    ) -> Result<RegisteredClient, ProviderError> {
        self.find_client(&request.client_id)
            .await?
            .filter(|client| client.allows_redirect(&request.redirect_uri))
            .ok_or(ProviderError::InvalidRequest)
    }

    /// Build the URL that takes the user back, naming ourselves as RFC 9207 asks.
    fn redirect(
        &self,
        redirect_uri: &str,
        state: Option<&str>,
        params: &[(&str, &str)],
    ) -> Result<String, ProviderError> {
        let mut url =
            parse_redirect_uri(redirect_uri).map_err(|_| ProviderError::InvalidRequest)?;
        url.query_pairs_mut()
            .extend_pairs(params)
            .extend_pairs(state.map(|state| ("state", state)))
            .append_pair("iss", &self.inner.config.issuer);
        Ok(url.into())
    }
}
