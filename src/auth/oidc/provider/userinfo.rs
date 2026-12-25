//! Telling a client about the user behind an access token.

use serde_json::{Map, Value};

use super::error::OAuthError;
use super::scopes::{OPENID, granted_claims};
use super::store::store_key;
use crate::auth::jwt::{ACCESS, Rules, verify};
use crate::auth::oidc::Provider;

impl Provider {
    /// The claims about the user that an access token gives access to. Read the token
    /// with [`bearer_token`](crate::auth::bearer_token).
    pub async fn userinfo(&self, access_token: &str) -> Result<Map<String, Value>, OAuthError> {
        let config = &self.inner.config;
        let rules = Rules {
            issuers: vec![config.issuer.clone()],
            audiences: Some(vec![config.audience.clone()]),
            leeway_secs: 0,
        };
        let token = verify(&self.inner.signer.keys(), access_token, &rules)
            .ok()
            .filter(|token| token.typ == ACCESS)
            .ok_or(OAuthError::invalid_token())?;
        let claim = |name: &str| token.claims.get(name).and_then(Value::as_str);
        if !claim("scope").is_some_and(|scope| scope.split(' ').any(|scope| scope == OPENID)) {
            return Err(OAuthError::insufficient_scope());
        }
        let key = store_key("access", claim("jti").unwrap_or_default());
        let grant = self.load(&key).await?.ok_or(OAuthError::invalid_token())?;
        if self.is_revoked(&grant).await? {
            return Err(OAuthError::invalid_token());
        }
        let mut claims = granted_claims(&grant);
        claims.insert("sub".into(), grant.subject.into());
        Ok(claims)
    }
}
