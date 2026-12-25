//! What can go wrong in a provider, for the app and for its clients.

use serde::Serialize;

use crate::error::with_sources;

/// Any error from the app's own stores and signers.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Why the provider could not be set up or could not finish a sign-in. These are
/// problems of the app, not of the client that sent the user.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProviderError {
    /// A setting is missing or cannot be used.
    #[error("{setting}: {message}")]
    InvalidConfig {
        /// The setting to fix, such as `issuer`.
        setting: &'static str,
        /// What is wrong with it.
        message: String,
    },
    /// A client cannot be registered like this.
    #[error("client `{client_id}`: {message}")]
    InvalidClient {
        /// The client.
        client_id: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// The user cannot be put into a token.
    #[error("the signed-in user cannot be used: {0}")]
    InvalidUser(&'static str),
    /// The app tried to set a claim that the provider sets.
    #[error("the claim `{0}` is reserved")]
    ReservedClaim(String),
    /// The client asked for a recent sign-in and the user's is older. Have them sign in
    /// again, and approve the same request.
    #[error("the user must sign in again")]
    LoginTooOld,
    /// The request does not match a registered client. It was changed after
    /// [`authorize`](crate::auth::oidc::Provider::authorize), or the client was.
    #[error("the request no longer matches a registered client")]
    InvalidRequest,
    /// The client or grant store failed.
    #[error("the {0} failed")]
    Store(&'static str, #[source] BoxError),
    /// The operating system could not supply random bytes.
    #[error("no random bytes are available")]
    Random,
}

impl ProviderError {
    pub(super) fn invalid_config(setting: &'static str, message: &str) -> Self {
        Self::InvalidConfig {
            setting,
            message: message.into(),
        }
    }
}

impl From<ProviderError> for crate::Error {
    /// A 500, with the cause in the log only.
    fn from(error: ProviderError) -> Self {
        Self::from_service("oidc provider", &error, false)
    }
}

/// An error for the client, in the form OAuth prescribes.
///
/// Serialize it as the JSON body, and answer with its `status` and `www_authenticate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{error}: {error_description}")]
#[non_exhaustive]
pub struct OAuthError {
    /// The OAuth error code, such as `invalid_grant`.
    pub error: &'static str,
    /// What went wrong, for the client's developers.
    pub error_description: &'static str,
    /// The HTTP status to answer with.
    #[serde(skip)]
    pub status: u16,
    /// The `WWW-Authenticate` header to answer with.
    #[serde(skip)]
    pub www_authenticate: Option<&'static str>,
}

impl OAuthError {
    pub(super) const fn new(error: &'static str, error_description: &'static str) -> Self {
        Self {
            error,
            error_description,
            status: 400,
            www_authenticate: None,
        }
    }

    pub(super) const fn invalid_client() -> Self {
        Self {
            status: 401,
            www_authenticate: Some("Basic realm=\"token\""),
            ..Self::new("invalid_client", "client authentication failed")
        }
    }

    pub(super) const fn invalid_token() -> Self {
        Self {
            status: 401,
            www_authenticate: Some("Bearer error=\"invalid_token\""),
            ..Self::new("invalid_token", "the access token is not valid")
        }
    }

    pub(super) const fn insufficient_scope() -> Self {
        Self {
            status: 403,
            www_authenticate: Some("Bearer error=\"insufficient_scope\", scope=\"openid\""),
            ..Self::new("insufficient_scope", "the access token lacks `openid`")
        }
    }

    const fn server_error() -> Self {
        Self {
            status: 500,
            ..Self::new("server_error", "something went wrong")
        }
    }
}

/// The cause is logged and kept from the client.
impl From<ProviderError> for OAuthError {
    fn from(error: ProviderError) -> Self {
        tracing::error!(error = with_sources(&error), "oidc provider failed");
        Self::server_error()
    }
}

/// Why an authorization request was refused, and what to do with the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizeError {
    /// Show the user an error page with this status. The client or redirect URL cannot be
    /// trusted, so the user must not be sent there.
    #[error("{0}")]
    Show(OAuthError),
    /// Redirect the user to this URL, which tells the client what was wrong.
    #[error("the request was refused")]
    Redirect(String),
}
