//! Why a token was refused, or could not be made.

use jsonwebtoken::errors::ErrorKind;

use crate::error::ErrorCode;

/// Why a token was refused, or could not be made. Never holds the token or a key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum JwtError {
    /// A setting is missing or cannot be used.
    #[error("{setting}: {message}")]
    InvalidConfig {
        /// The setting to fix, such as `audience`.
        setting: &'static str,
        /// What is wrong with it.
        message: String,
    },
    /// A key cannot be used.
    #[error("key `{id}` cannot be used: {message}")]
    InvalidKey {
        /// ID of the refused key. Empty if the ID itself is at fault, because then it may be
        /// a key that was passed in the wrong place.
        id: String,
        /// What is wrong with it.
        message: &'static str,
    },
    /// The text is not a token.
    #[error("the token is malformed")]
    Malformed,
    /// The token names a key that is not configured.
    #[error("the token was signed with an unknown key")]
    UnknownKey,
    /// The token's algorithm is not the one its key is for.
    #[error("the token uses the wrong algorithm for its key")]
    WrongAlgorithm,
    /// The signature does not match.
    #[error("the token's signature is wrong")]
    BadSignature,
    /// The token has expired.
    #[error("the token has expired")]
    Expired,
    /// The token is not valid yet.
    #[error("the token is not valid yet")]
    NotYetValid,
    /// The token comes from another issuer.
    #[error("the token has the wrong issuer")]
    WrongIssuer,
    /// The token is meant for another service.
    #[error("the token has the wrong audience")]
    WrongAudience,
    /// The token is of another kind, such as a refresh token used as an access token.
    #[error("the token is of the wrong kind")]
    WrongKind,
    /// A required claim is missing or has the wrong type.
    #[error("the token's `{0}` claim is missing or invalid")]
    InvalidClaim(String),
    /// The token is genuine, but its claims do not fit the requested type.
    #[error("the token's claims do not fit the expected type")]
    UnexpectedClaims,
    /// The app tried to set a claim that is set for it.
    #[error("the claim `{0}` is reserved")]
    ReservedClaim(String),
    /// The app's claims are not a JSON object.
    #[error("custom claims must serialize to a JSON object")]
    ClaimsNotAnObject,
    /// The active key can only verify.
    #[error("there is no private key to sign with")]
    CannotSign,
    /// Signing failed.
    #[error("the token could not be signed")]
    Signing,
}

impl JwtError {
    pub(super) fn invalid_config(setting: &'static str, message: &str) -> Self {
        Self::InvalidConfig {
            setting,
            message: message.into(),
        }
    }

    pub(super) fn invalid_key(id: &str, message: &'static str) -> Self {
        Self::InvalidKey {
            id: id.into(),
            message,
        }
    }

    /// Whether the token is to blame, rather than the app or its settings. Answer these
    /// with a 401.
    pub fn is_token_error(&self) -> bool {
        matches!(
            self,
            Self::Malformed
                | Self::UnknownKey
                | Self::WrongAlgorithm
                | Self::BadSignature
                | Self::Expired
                | Self::NotYetValid
                | Self::WrongIssuer
                | Self::WrongAudience
                | Self::WrongKind
                | Self::InvalidClaim(_)
                | Self::UnexpectedClaims
        )
    }

    pub(super) fn from_verification(error: &jsonwebtoken::errors::Error) -> Self {
        match error.kind() {
            ErrorKind::InvalidSignature => Self::BadSignature,
            ErrorKind::InvalidAlgorithm | ErrorKind::InvalidKeyFormat => Self::WrongAlgorithm,
            ErrorKind::ExpiredSignature => Self::Expired,
            ErrorKind::ImmatureSignature => Self::NotYetValid,
            ErrorKind::InvalidIssuer => Self::WrongIssuer,
            ErrorKind::InvalidAudience => Self::WrongAudience,
            ErrorKind::MissingRequiredClaim(claim) | ErrorKind::InvalidClaimFormat(claim) => {
                Self::InvalidClaim(claim.clone())
            }
            _ => Self::Malformed,
        }
    }
}

impl From<JwtError> for crate::Error {
    /// A 401 for a bad token, saying only whether it expired. Anything else is a 500,
    /// with the cause in the log only.
    fn from(error: JwtError) -> Self {
        if error == JwtError::Expired {
            return Self::new(ErrorCode::TokenExpired, "The token has expired");
        }
        if error.is_token_error() {
            tracing::debug!(%error, "token refused");
            return Self::new(ErrorCode::TokenInvalid, "The token is not valid");
        }
        Self::from_service("jwt", &error, false)
    }
}
