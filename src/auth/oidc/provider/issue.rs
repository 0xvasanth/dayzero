//! Making the tokens that a client gets.

use serde_json::{Map, Value, json};

use super::error::{OAuthError, ProviderError};
use super::grants::Grant;
use super::scopes::{OFFLINE_ACCESS, OPENID, granted_claims};
use super::store::store_key;
use super::types::TokenResponse;
use crate::auth::jwt::{ACCESS, signed_token, unix_now, unsigned_token};
use crate::auth::oidc::Provider;
use crate::auth::oidc::random::random_token;

impl Provider {
    /// Issue an access token, an ID token, and a refresh token if asked and granted.
    pub(super) async fn issue(
        &self,
        grant: Grant,
        with_refresh: bool,
    ) -> Result<TokenResponse, OAuthError> {
        let config = &self.inner.config;
        let (access_token, token_id) = self
            .sign_access_token(&grant.subject, &grant.client_id, &grant.scopes)
            .await?;
        let mut response = self.response(access_token, &grant.scopes);
        if grant.scopes.iter().any(|scope| scope == OPENID) {
            let now = unix_now();
            let userinfo = Grant {
                expires_at: now + config.access_ttl_secs,
                ..grant.clone()
            };
            let key = store_key("access", &token_id);
            self.save(&key, &userinfo, config.access_ttl_secs).await?;

            let mut claims = granted_claims(&grant);
            claims.extend(object(json!({
                "iss": config.issuer,
                "sub": grant.subject,
                "aud": grant.client_id,
                "iat": now,
                "exp": now + config.id_ttl_secs,
            })));
            if let Some(nonce) = &grant.nonce {
                claims.insert("nonce".into(), nonce.as_str().into());
            }
            if let Some(auth_time) = grant.auth_time {
                claims.insert("auth_time".into(), auth_time.into());
            }
            response.id_token = Some(self.sign("JWT", claims).await?);
        }
        if with_refresh {
            response.refresh_token = self.issue_refresh_token(grant).await?;
        }
        Ok(response)
    }

    pub(super) async fn issue_refresh_token(
        &self,
        mut grant: Grant,
    ) -> Result<Option<String>, ProviderError> {
        if !grant.scopes.iter().any(|scope| scope == OFFLINE_ACCESS) {
            return Ok(None);
        }
        let ttl = self.inner.config.refresh_ttl_secs;
        grant.expires_at = unix_now() + ttl;
        let token = random_token().ok_or(ProviderError::Random)?;
        self.save(&store_key("refresh", &token), &grant, ttl)
            .await?;
        Ok(Some(token))
    }

    /// Returns the token and its ID.
    pub(super) async fn sign_access_token(
        &self,
        subject: &str,
        client_id: &str,
        scopes: &[String],
    ) -> Result<(String, String), ProviderError> {
        let config = &self.inner.config;
        let now = unix_now();
        let id = random_token().ok_or(ProviderError::Random)?;
        let claims = object(json!({
            "iss": config.issuer,
            "sub": subject,
            "aud": config.audience,
            "iat": now,
            "exp": now + config.access_ttl_secs,
            "jti": id,
            "client_id": client_id,
            "scope": scopes.join(" "),
        }));
        Ok((self.sign(ACCESS, claims).await?, id))
    }

    async fn sign(&self, typ: &str, claims: Map<String, Value>) -> Result<String, ProviderError> {
        let failed = |error| ProviderError::Store("token signer", error);
        let signer = &self.inner.signer;
        let keys = signer.keys();
        let key = keys
            .first()
            .ok_or_else(|| failed("it has no key to sign with".into()))?;
        let unsigned = unsigned_token(typ, key, claims);
        let signature = signer
            .sign(key.id(), unsigned.as_bytes())
            .await
            .map_err(failed)?;
        Ok(signed_token(&unsigned, &signature))
    }

    pub(super) fn response(&self, access_token: String, scopes: &[String]) -> TokenResponse {
        TokenResponse {
            access_token,
            token_type: "Bearer",
            expires_in: self.inner.config.access_ttl_secs,
            scope: scopes.join(" "),
            id_token: None,
            refresh_token: None,
        }
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}
