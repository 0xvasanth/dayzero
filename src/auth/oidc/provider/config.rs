//! The settings of a provider, and their checks.

use serde::Deserialize;

use super::scopes::OPENID;
use crate::auth::oidc::ProviderError;
use crate::auth::oidc::address::secure_url;

const MAX_CODE_TTL_SECS: u64 = 600;
/// About 100 years, which keeps date arithmetic from overflowing.
const MAX_TTL_SECS: u64 = 3_000_000_000;

/// Settings for [`Provider`](crate::auth::oidc::Provider). `issuer` is required.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    /// This provider's public URL, without a slash at the end. Must be HTTPS, except on
    /// localhost. The endpoints are expected below it.
    pub issuer: String,
    /// The audience of access tokens: the API that accepts them. Empty means the issuer.
    pub audience: String,
    /// The scopes to list in the discovery document. What a client may be granted is up
    /// to its registration.
    pub scopes: Vec<String>,
    /// Seconds a code is valid. At most 600.
    pub code_ttl_secs: u64,
    /// Seconds an access token is valid.
    pub access_ttl_secs: u64,
    /// Seconds an ID token is valid.
    pub id_ttl_secs: u64,
    /// Seconds a refresh token is valid. Each use starts the time again.
    pub refresh_ttl_secs: u64,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            issuer: String::new(),
            audience: String::new(),
            scopes: ["openid", "email", "profile", "offline_access"]
                .map(Into::into)
                .into(),
            code_ttl_secs: 60,
            access_ttl_secs: 15 * 60,
            id_ttl_secs: 60 * 60,
            refresh_ttl_secs: 30 * 24 * 60 * 60,
        }
    }
}

impl ProviderConfig {
    pub(super) fn check(&self) -> Result<(), ProviderError> {
        let invalid = |setting, message| Err(ProviderError::invalid_config(setting, message));
        match secure_url(&self.issuer) {
            Err(message) => return invalid("issuer", message),
            Ok(url) if url.query().is_some() || self.issuer.ends_with('/') => {
                return invalid("issuer", "must have no query and no slash at the end");
            }
            Ok(_) => {}
        }
        if self.code_ttl_secs > MAX_CODE_TTL_SECS {
            return invalid("code_ttl_secs", "must be at most 600");
        }
        for (setting, ttl) in [
            ("code_ttl_secs", self.code_ttl_secs),
            ("access_ttl_secs", self.access_ttl_secs),
            ("id_ttl_secs", self.id_ttl_secs),
            ("refresh_ttl_secs", self.refresh_ttl_secs),
        ] {
            if !(1..=MAX_TTL_SECS).contains(&ttl) {
                return invalid(setting, "must be at least 1, and less than 100 years");
            }
        }
        if !self.scopes.iter().any(|scope| scope == OPENID) {
            return invalid("scopes", "must include `openid`");
        }
        Ok(())
    }
}
