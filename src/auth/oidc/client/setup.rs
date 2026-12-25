//! Connecting to a provider.

use std::fmt;
use std::sync::Arc;

use crate::auth::oidc::jwks::JwksCache;
use crate::auth::oidc::{OidcConfig, OidcError, ProviderMetadata};
use crate::clients::http;
use crate::runtime::HealthCheck;

/// Signs users in through an OpenID Connect provider. Cheap to clone.
#[derive(Clone)]
pub struct OidcClient {
    pub(super) inner: Arc<Inner>,
    pub(super) http: http::Http,
}

impl fmt::Debug for OidcClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcClient")
            .field("config", &self.inner.config)
            .field("provider", &self.inner.provider)
            .finish_non_exhaustive()
    }
}

pub(super) struct Inner {
    pub(super) config: OidcConfig,
    pub(super) provider: ProviderMetadata,
    pub(super) jwks: JwksCache,
}

impl OidcClient {
    /// Set up from settings, reading the provider's discovery document.
    pub async fn connect(config: &OidcConfig) -> Result<Self, OidcError> {
        if config.issuer.is_empty() {
            return Err(OidcError::invalid_config("issuer", "is required"));
        }
        let http = default_http()?;
        let provider = ProviderMetadata::discover(&config.issuer, &http).await?;
        Ok(Self::new(provider, config)?.with_http(http))
    }

    /// Set up for a provider whose endpoints are known. Nothing is sent.
    pub fn new(provider: ProviderMetadata, config: &OidcConfig) -> Result<Self, OidcError> {
        provider.validate()?;
        config.check()?;
        let inner = Inner {
            config: config.clone(),
            jwks: JwksCache::new(provider.jwks_uri.clone()),
            provider,
        };
        Ok(Self {
            inner: Arc::new(inner),
            http: default_http()?,
        })
    }

    /// Use another HTTP client, for example one with a proxy.
    pub fn with_http(mut self, http: http::Http) -> Self {
        self.http = http;
        self
    }

    /// The provider's endpoints.
    pub fn provider(&self) -> &ProviderMetadata {
        &self.inner.provider
    }

    /// A check named `oidc` that the provider's keys can be fetched. Leave it out if the
    /// app can do its work while nobody can sign in.
    pub fn health(&self) -> HealthCheck {
        self.http
            .health("oidc", self.inner.provider.jwks_uri.as_str())
    }
}

fn default_http() -> Result<http::Http, OidcError> {
    Ok(http::Http::connect(&crate::config::HttpConfig {
        timeout_secs: 10,
        max_response_bytes: 1024 * 1024,
        ..Default::default()
    })?)
}
