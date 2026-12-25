//! Why a sign-in through a provider failed.

use crate::auth::JwtError;
use crate::clients::http;
use crate::error::ErrorCode;

/// Why a sign-in through a provider failed. Never holds tokens, codes or secrets.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum OidcError {
    /// A setting is missing or cannot be used.
    #[error("{setting}: {message}")]
    InvalidConfig {
        /// The setting to fix, such as `redirect_uri`.
        setting: &'static str,
        /// What is wrong with it.
        message: String,
    },
    /// The provider's description of itself cannot be used.
    #[error("the provider's metadata cannot be used: {0}")]
    InvalidMetadata(String),
    /// The provider could not be reached or answered with something unexpected.
    #[error("the provider did not answer properly: {0}")]
    Http(#[from] http::HttpError),
    /// The provider publishes no signing key that we support.
    #[error("the provider publishes no usable signing key")]
    NoKeys,
    /// The callback does not belong to this login. The user may have started twice, or
    /// someone is trying to sign them in to another account.
    #[error("the callback does not belong to this login")]
    WrongState,
    /// The callback comes from another provider than the login was started with.
    #[error("the callback comes from another provider")]
    WrongProvider,
    /// The provider refused, for example because the user declined.
    #[error("the provider refused: {error}")]
    Refused {
        /// The OAuth error code, such as `access_denied` or `invalid_grant`.
        error: String,
        /// The provider's explanation, for logs.
        description: Option<String>,
    },
    /// The callback or token response lacks something required.
    #[error("the provider's answer has no {0}")]
    Missing(&'static str),
    /// The ID token is not valid.
    #[error("the ID token was refused: {0}")]
    InvalidIdToken(#[from] JwtError),
    /// The ID token was issued for another login.
    #[error("the ID token belongs to another login")]
    WrongNonce,
    /// The ID token is about another user than before.
    #[error("the ID token is about another user")]
    WrongSubject,
    /// The app asked for a recent sign-in with `max_age`, and the user's is older.
    #[error("the user's sign-in at the provider is too old")]
    LoginTooOld,
    /// The operating system could not supply random bytes.
    #[error("no random bytes are available")]
    Random,
}

impl OidcError {
    pub(super) fn invalid_config(setting: &'static str, message: &str) -> Self {
        Self::InvalidConfig {
            setting,
            message: message.into(),
        }
    }

    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        matches!(self, Self::Http(error) if error.is_temporary())
    }
}

impl From<OidcError> for crate::Error {
    /// A 401 if this sign-in is at fault and starting again may help. Anything else is a
    /// 503 or 500, with the cause in the log only.
    fn from(error: OidcError) -> Self {
        let sign_in_failed = match &error {
            OidcError::WrongState
            | OidcError::WrongProvider
            | OidcError::WrongNonce
            | OidcError::WrongSubject
            | OidcError::LoginTooOld => true,
            OidcError::InvalidIdToken(error) => error.is_token_error(),
            // Other refusals, such as `invalid_client`, mean that our settings are wrong.
            OidcError::Refused { error, .. } => matches!(
                error.as_str(),
                "access_denied"
                    | "invalid_grant"
                    | "login_required"
                    | "consent_required"
                    | "interaction_required"
                    | "account_selection_required"
            ),
            OidcError::Missing(what) => *what == "code",
            _ => false,
        };
        if sign_in_failed {
            tracing::info!(%error, "sign-in failed");
            return Self::new(ErrorCode::Unauthorized, "The sign-in failed");
        }
        let temporary = error.is_temporary();
        Self::from_service("oidc", &error, temporary)
    }
}
