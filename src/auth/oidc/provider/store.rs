//! Reading and writing grants: what is remembered, under which name and for how long.

use std::time::Duration;

use super::error::{BoxError, ProviderError};
use super::grants::Grant;
use crate::auth::jwt::unix_now;
use crate::auth::oidc::Provider;
use crate::auth::oidc::random::sha256;

/// Added to the time a revocation is remembered, for tokens issued at the same moment.
const REVOCATION_MARGIN_SECS: u64 = 60 * 60;

impl Provider {
    pub(super) async fn save(
        &self,
        key: &str,
        grant: &Grant,
        ttl: u64,
    ) -> Result<(), ProviderError> {
        let saved = self.grants.save(key, grant, Duration::from_secs(ttl)).await;
        saved.map_err(store_failed)
    }

    pub(super) async fn load(&self, key: &str) -> Result<Option<Grant>, ProviderError> {
        let grant = self.grants.load(key).await.map_err(store_failed)?;
        Ok(grant.filter(|grant| grant.expires_at > unix_now()))
    }

    pub(super) async fn mark(&self, key: &str, ttl: u64) -> Result<bool, ProviderError> {
        // Longer than what it marks can live, so that the mark never goes first.
        let ttl = Duration::from_secs(ttl + REVOCATION_MARGIN_SECS);
        self.grants.mark(key, ttl).await.map_err(store_failed)
    }

    pub(super) async fn is_marked(&self, key: &str) -> Result<bool, ProviderError> {
        self.grants.is_marked(key).await.map_err(store_failed)
    }

    pub(super) async fn is_revoked(&self, grant: &Grant) -> Result<bool, ProviderError> {
        self.is_marked(&store_key("revoked", &grant.id)).await
    }

    /// End everything that came from one sign-in, including tokens that another request
    /// is about to save: they are checked against this when used.
    pub(super) async fn revoke(&self, grant: &Grant, reason: &str) -> Result<(), ProviderError> {
        tracing::warn!(client_id = grant.client_id, reason, "sign-in revoked");
        let config = &self.inner.config;
        let ttl = config.refresh_ttl_secs.max(config.access_ttl_secs);
        self.mark(&store_key("revoked", &grant.id), ttl).await?;
        Ok(())
    }
}

/// Tokens are stored as hashes. The kind keeps a code from being used as another token.
pub(super) fn store_key(kind: &str, token: &str) -> String {
    format!("{kind}:{}", sha256(token))
}

fn store_failed(error: BoxError) -> ProviderError {
    ProviderError::Store("grant store", error)
}
