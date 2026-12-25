//! The apps that may send users here, and how they prove who they are.

use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::auth::oidc::address::parse_redirect_uri;
use crate::auth::oidc::provider::{BoxError, ProviderError};
use crate::auth::oidc::random::sha256;
use crate::security::constant_time_eq;

const MIN_SECRET_LEN: usize = 32;

/// An app that may send users here to sign in.
///
/// It can be stored as JSON: secrets are kept only as hashes.
#[derive(Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RegisteredClient {
    /// The client's ID.
    pub client_id: String,
    /// SHA-256 hashes of the secrets it may use, in URL-safe base64. More than one
    /// allows changing the secret without an outage.
    pub secret_hashes: Vec<String>,
    /// Whether the client has no secret, as with mobile and browser apps.
    pub public: bool,
    /// Where users may be sent back to. Compared exactly.
    pub redirect_uris: Vec<String>,
    /// The scopes it may be granted.
    pub scopes: Vec<String>,
    /// Whether it may get tokens for itself, without a user.
    pub client_credentials: bool,
}

impl RegisteredClient {
    /// A client that runs on a server and can keep a secret. Use a random secret of at
    /// least 32 characters: only its fast hash is kept, which would not protect a
    /// guessable one.
    pub fn confidential(client_id: impl Into<String>, secret: &str) -> Result<Self, ProviderError> {
        let mut client = Self::public(client_id);
        client.public = false;
        client.with_secret(secret)
    }

    /// A mobile or browser app, which cannot keep a secret. PKCE protects its logins.
    pub fn public(client_id: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            secret_hashes: Vec::new(),
            public: true,
            redirect_uris: Vec::new(),
            scopes: ["openid", "email", "profile"].map(Into::into).into(),
            client_credentials: false,
        }
    }

    /// Accept one more secret.
    pub fn with_secret(mut self, secret: &str) -> Result<Self, ProviderError> {
        if self.public {
            return Err(self.invalid("a public client cannot have a secret"));
        }
        if secret.len() < MIN_SECRET_LEN {
            return Err(self.invalid("a secret must be at least 32 characters"));
        }
        self.secret_hashes.push(sha256(secret));
        Ok(self)
    }

    /// Allow sending users back to `uri`: HTTPS, HTTP to localhost, or an app's own
    /// scheme with a dot in it, such as `com.example.app:/callback`.
    pub fn with_redirect_uri(mut self, uri: impl Into<String>) -> Result<Self, ProviderError> {
        let uri = uri.into();
        parse_redirect_uri(&uri).map_err(|message| self.invalid(message))?;
        self.redirect_uris.push(uri);
        Ok(self)
    }

    /// Replace the allowed scopes, which are `openid`, `email` and `profile`. Add
    /// `offline_access` to allow refresh tokens.
    pub fn with_scopes<S: Into<String>>(mut self, scopes: impl IntoIterator<Item = S>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Allow the client to get tokens for itself, with those of its scopes that are not
    /// about a user. Has no effect on a public client.
    pub fn with_client_credentials(mut self) -> Self {
        self.client_credentials = true;
        self
    }

    /// Whether the client can prove itself with one of `secrets`. A public one must have none.
    pub(super) fn accepts(&self, secrets: &[String]) -> bool {
        if self.public {
            return secrets.is_empty();
        }
        secrets.iter().any(|secret| {
            let hash = sha256(secret);
            self.secret_hashes
                .iter()
                .any(|known| constant_time_eq(known.as_bytes(), hash.as_bytes()))
        })
    }

    /// Whether users may be sent to `uri`. It is checked again because a client may come
    /// from a database and not from `with_redirect_uri`.
    pub(super) fn allows_redirect(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|known| known == uri) && parse_redirect_uri(uri).is_ok()
    }

    pub(super) fn allows_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|known| known == scope)
    }

    fn invalid(&self, message: &'static str) -> ProviderError {
        ProviderError::InvalidClient {
            client_id: self.client_id.clone(),
            message,
        }
    }
}

impl fmt::Debug for RegisteredClient {
    /// Shows how many secrets there are, not their hashes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredClient")
            .field("client_id", &self.client_id)
            .field("secret_hashes", &self.secret_hashes.len())
            .field("public", &self.public)
            .field("redirect_uris", &self.redirect_uris)
            .field("scopes", &self.scopes)
            .field("client_credentials", &self.client_credentials)
            .finish()
    }
}

/// Finds registered clients. A `Vec<RegisteredClient>` is one; implement this to read
/// them from a database.
#[async_trait]
pub trait ClientStore: Send + Sync + 'static {
    /// The client with this ID, or `None` if there is none. A failed lookup must be an
    /// error, not `None`.
    async fn find(&self, client_id: &str) -> Result<Option<RegisteredClient>, BoxError>;
}

#[async_trait]
impl ClientStore for Vec<RegisteredClient> {
    async fn find(&self, client_id: &str) -> Result<Option<RegisteredClient>, BoxError> {
        Ok(self
            .iter()
            .find(|client| client.client_id == client_id)
            .cloned())
    }
}
