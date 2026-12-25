//! What a provider says about itself.

use serde::Deserialize;

use crate::auth::oidc::OidcError;
use crate::auth::oidc::address::secure_url;
use crate::clients::http;

const GOOGLE: &str = "https://accounts.google.com";

/// Where a provider's endpoints are and what it supports.
#[derive(Debug, Clone, Deserialize)]
#[non_exhaustive]
pub struct ProviderMetadata {
    /// The provider's name for itself, a URL. ID tokens must carry it as `iss`.
    pub issuer: String,
    /// Other names accepted in ID tokens, for providers that use two.
    #[serde(skip)]
    pub other_issuers: Vec<String>,
    /// Where users are sent to sign in.
    pub authorization_endpoint: String,
    /// Where codes are exchanged for tokens.
    pub token_endpoint: String,
    /// Where the signing keys are published.
    pub jwks_uri: String,
    /// How a client may send its secret. Empty means `client_secret_basic`.
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Vec<String>,
    /// Whether the callback always names the provider (RFC 9207). If so, one without a
    /// name is refused.
    #[serde(default)]
    pub authorization_response_iss_parameter_supported: bool,
}

impl ProviderMetadata {
    /// Endpoints known in advance, for a provider without a discovery document.
    pub fn new(
        issuer: impl Into<String>,
        authorization_endpoint: impl Into<String>,
        token_endpoint: impl Into<String>,
        jwks_uri: impl Into<String>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            other_issuers: Vec::new(),
            authorization_endpoint: authorization_endpoint.into(),
            token_endpoint: token_endpoint.into(),
            jwks_uri: jwks_uri.into(),
            token_endpoint_auth_methods_supported: Vec::new(),
            authorization_response_iss_parameter_supported: false,
        }
    }

    /// Google, without a discovery request.
    pub fn google() -> Self {
        Self::new(
            GOOGLE,
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://oauth2.googleapis.com/token",
            "https://www.googleapis.com/oauth2/v3/certs",
        )
        .with_known_quirks()
    }

    /// Read `{issuer}/.well-known/openid-configuration`. The document must name exactly
    /// the same issuer.
    pub async fn discover(issuer: &str, http: &http::Http) -> Result<Self, OidcError> {
        secure_url(issuer).map_err(|message| OidcError::InvalidConfig {
            setting: "issuer",
            message: message.into(),
        })?;
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let metadata: Self = http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if metadata.issuer != issuer {
            return Err(OidcError::InvalidMetadata(
                "it names another issuer than the `issuer` setting, which must match exactly"
                    .into(),
            ));
        }
        Ok(metadata.with_known_quirks())
    }

    pub(super) fn validate(&self) -> Result<(), OidcError> {
        for (name, url) in [
            ("issuer", &self.issuer),
            ("authorization_endpoint", &self.authorization_endpoint),
            ("token_endpoint", &self.token_endpoint),
            ("jwks_uri", &self.jwks_uri),
        ] {
            secure_url(url)
                .map_err(|message| OidcError::InvalidMetadata(format!("{name} {message}")))?;
        }
        Ok(())
    }

    /// Google documents that its ID tokens may leave out the `https://`.
    fn with_known_quirks(mut self) -> Self {
        if self.issuer == GOOGLE {
            self.other_issuers = vec!["accounts.google.com".into()];
        }
        self
    }
}
