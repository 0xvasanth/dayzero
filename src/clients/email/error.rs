//! Why an email was not sent.

/// Errors from [`Email`](crate::email::Email). The provider's own words, which are part of the
/// message, can name an address that it refused.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EmailError {
    /// The settings cannot be used.
    #[error("invalid email settings: {0}")]
    InvalidConfig(String),
    /// The email cannot be used. Nothing was sent. The message names the field but does
    /// not repeat its value.
    #[error("invalid email: {0}")]
    InvalidEmail(String),
    /// The provider did not accept the email, so it was not sent.
    #[error("email was not sent: {message}")]
    NotSent {
        /// What went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
    /// The connection failed after the email went out, so the provider may have accepted it.
    /// Sending again can deliver it twice.
    #[error("email may or may not have been sent: {message}")]
    Unknown {
        /// What went wrong.
        message: String,
    },
    /// The provider cannot take emails now, as far as a check can tell.
    #[error("the email provider is not ready: {message}")]
    NotReady {
        /// What went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
}

impl EmailError {
    /// Whether the email was certainly not sent and trying again later may work. This is
    /// false for [`Unknown`](Self::Unknown): repeating it is a choice between an email
    /// that may arrive twice and one that may not arrive.
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            Self::NotSent {
                temporary: true,
                ..
            } | Self::NotReady {
                temporary: true,
                ..
            }
        )
    }
}

impl From<EmailError> for crate::Error {
    fn from(error: EmailError) -> Self {
        Self::from_service("email", &error, error.is_temporary())
    }
}
