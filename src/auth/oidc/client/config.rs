//! The settings for signing in with another provider, and their checks.

use std::fmt;

use serde::Deserialize;

use crate::auth::oidc::OidcError;
use crate::auth::oidc::address::parse_redirect_uri;
use crate::config::redact::redact_secret;

/// Settings for [`OidcClient`](crate::auth::oidc::OidcClient). `client_id` and
/// `redirect_uri` are required.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct OidcConfig {
    /// The provider's issuer URL, exactly as it names itself. Only
    /// [`connect`](crate::auth::oidc::OidcClient::connect) uses it.
    pub issuer: String,
    /// The ID the provider gave this app.
    pub client_id: String,
    /// The secret that belongs to it. Empty for a public client, which has none.
    pub client_secret: String,
    /// Where the provider sends users back to. Must be registered there, and use HTTPS
    /// except on localhost.
    pub redirect_uri: String,
    /// What to ask for, separated by spaces. Must include `openid`.
    pub scopes: String,
    /// Other client IDs, such as those of a mobile app, whose ID tokens
    /// [`verify_id_token`](crate::auth::oidc::OidcClient::verify_id_token) also accepts.
    pub other_client_ids: Vec<String>,
}

impl Default for OidcConfig {
    fn default() -> Self {
        Self {
            issuer: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: String::new(),
            scopes: "openid email profile".into(),
            other_client_ids: Vec::new(),
        }
    }
}

impl fmt::Debug for OidcConfig {
    /// Hides the secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            issuer,
            client_id,
            client_secret,
            redirect_uri,
            scopes,
            other_client_ids,
        } = self;
        f.debug_struct("OidcConfig")
            .field("issuer", issuer)
            .field("client_id", client_id)
            .field("client_secret", &redact_secret(client_secret))
            .field("redirect_uri", redirect_uri)
            .field("scopes", scopes)
            .field("other_client_ids", other_client_ids)
            .finish()
    }
}

impl OidcConfig {
    /// Check everything but `issuer`, which only discovery needs.
    pub(super) fn check(&self) -> Result<(), OidcError> {
        if self.client_id.is_empty() {
            return Err(OidcError::invalid_config("client_id", "is required"));
        }
        parse_redirect_uri(&self.redirect_uri)
            .map_err(|message| OidcError::invalid_config("redirect_uri", message))?;
        if !self.scopes.split(' ').any(|scope| scope == "openid") {
            return Err(OidcError::invalid_config("scopes", "must include `openid`"));
        }
        Ok(())
    }
}
