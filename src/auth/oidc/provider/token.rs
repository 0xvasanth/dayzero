//! Trading a code, a refresh token or a client's own secret for tokens.
//!
//! A code or refresh token is used up in the last step, once its new tokens are signed and
//! saved. If anything fails before that, the client can try again with what it has. Of several
//! requests at once, only the one that used it up gets its tokens. The tokens of the others were
//! never sent to anyone, and are revoked with the rest of the sign-in.

use super::clients::RegisteredClient;
use super::error::OAuthError;
use super::grants::Grant;
use super::pkce::is_proven;
use super::scopes::{OPENID, is_about_user};
use super::store::store_key;
use super::types::{TokenRequest, TokenResponse};
use crate::auth::oidc::Provider;

impl Provider {
    /// Answer a token request. `authorization` is the value of the `Authorization`
    /// header, if there is one.
    pub async fn token(
        &self,
        request: &TokenRequest,
        authorization: Option<&str>,
    ) -> Result<TokenResponse, OAuthError> {
        let client = self.authenticate(request, authorization).await?;
        match request.grant_type.as_deref() {
            Some("authorization_code") => self.redeem_code(&client, request).await,
            Some("refresh_token") => self.refresh(&client, request).await,
            Some("client_credentials") => self.client_credentials(&client, request).await,
            Some(_) => Err(OAuthError::new(
                "unsupported_grant_type",
                "use authorization_code, refresh_token or client_credentials",
            )),
            None => Err(OAuthError::new("invalid_request", "grant_type is missing")),
        }
    }

    async fn redeem_code(
        &self,
        client: &RegisteredClient,
        request: &TokenRequest,
    ) -> Result<TokenResponse, OAuthError> {
        const INVALID: OAuthError =
            OAuthError::new("invalid_grant", "the code is invalid, expired or used");
        let missing = |description| OAuthError::new("invalid_request", description);
        let code = request.code.as_deref().ok_or(missing("code is missing"))?;
        let verifier = request
            .code_verifier
            .as_deref()
            .ok_or(missing("code_verifier is missing"))?;
        let redirect_uri = request
            .redirect_uri
            .as_deref()
            .ok_or(missing("redirect_uri is missing"))?;

        let key = store_key("code", code);
        let grant = self.load(&key).await?.ok_or(INVALID)?;
        if grant.client_id != client.client_id {
            return Err(INVALID);
        }
        let proven =
            grant.redirect_uri == redirect_uri && is_proven(verifier, &grant.code_challenge);
        let ttl = self.inner.config.code_ttl_secs;
        if !proven {
            // Used up even by a failed attempt, so that there is no second guess.
            self.mark(&key, ttl).await?;
            return Err(INVALID);
        }
        // Asked first as well, so that noticing a theft does not depend on the signer.
        if !self.is_marked(&key).await? {
            let response = self.issue(grant.clone(), true).await?;
            if self.mark(&key, ttl).await? {
                return Ok(response);
            }
        }
        self.revoke(&grant, "a code was used twice").await?;
        Err(INVALID)
    }

    async fn refresh(
        &self,
        client: &RegisteredClient,
        request: &TokenRequest,
    ) -> Result<TokenResponse, OAuthError> {
        const INVALID: OAuthError = OAuthError::new(
            "invalid_grant",
            "the refresh token is invalid, expired or used",
        );
        let token = request.refresh_token.as_deref().ok_or(OAuthError::new(
            "invalid_request",
            "refresh_token is missing",
        ))?;
        let key = store_key("refresh", token);
        let mut grant = self.load(&key).await?.ok_or(INVALID)?;
        if grant.client_id != client.client_id || self.is_revoked(&grant).await? {
            return Err(INVALID);
        }
        let narrower = request.scope.as_deref().filter(|scope| !scope.is_empty());
        // Checked before the token is used up, so that a mistake here costs nothing.
        if let Some(scope) = narrower
            && !scope
                .split(' ')
                .all(|scope| grant.scopes.iter().any(|granted| granted == scope))
        {
            return Err(OAuthError::new(
                "invalid_scope",
                "the scope is wider than the original grant",
            ));
        }
        // Asked first as well, so that noticing a theft does not depend on the signer.
        if !self.is_marked(&key).await? {
            // The client may have lost a scope since.
            grant.scopes.retain(|scope| client.allows_scope(scope));
            if !grant.scopes.iter().any(|scope| scope == OPENID) {
                return Err(INVALID);
            }
            // It belongs to the original login only.
            grant.nonce = None;
            let response = self.issue_next(grant.clone(), narrower).await?;
            if self.mark(&key, self.inner.config.refresh_ttl_secs).await? {
                return Ok(response);
            }
        }
        self.revoke(&grant, "a refresh token was used twice")
            .await?;
        Err(INVALID)
    }

    /// The tokens that follow a refresh. With a `narrower` scope they are good for less, but the
    /// next refresh may ask for the whole grant again.
    async fn issue_next(
        &self,
        grant: Grant,
        narrower: Option<&str>,
    ) -> Result<TokenResponse, OAuthError> {
        let mut now = grant.clone();
        if let Some(scope) = narrower {
            now.scopes
                .retain(|granted| scope.split(' ').any(|scope| scope == granted));
        }
        let mut response = self.issue(now, false).await?;
        response.refresh_token = self.issue_refresh_token(grant).await?;
        Ok(response)
    }

    async fn client_credentials(
        &self,
        client: &RegisteredClient,
        request: &TokenRequest,
    ) -> Result<TokenResponse, OAuthError> {
        if client.public || !client.client_credentials {
            return Err(OAuthError::new(
                "unauthorized_client",
                "this client may not get tokens for itself",
            ));
        }
        let scopes: Vec<String> = match request.scope.as_deref().filter(|s| !s.is_empty()) {
            Some(scope) => {
                if !scope
                    .split(' ')
                    .all(|scope| client.allows_scope(scope) && !is_about_user(scope))
                {
                    return Err(OAuthError::new(
                        "invalid_scope",
                        "a scope is not allowed for this client",
                    ));
                }
                scope.split(' ').map(Into::into).collect()
            }
            None => client
                .scopes
                .iter()
                .filter(|scope| !is_about_user(scope))
                .cloned()
                .collect(),
        };
        let (access_token, _) = self
            .sign_access_token(&client.client_id, &client.client_id, &scopes)
            .await?;
        Ok(self.response(access_token, &scopes))
    }
}
