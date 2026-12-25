//! Why files could not be dropped from the caches.

use std::time::Duration;

/// Errors from [`Cdn`](crate::cdn::Cdn) and its providers.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CdnError {
    /// The settings cannot be used.
    #[error("invalid cdn settings: {0}")]
    InvalidConfig(String),
    /// The input cannot be used. Nothing was sent.
    #[error("invalid cdn input: {0}")]
    InvalidInput(String),
    /// The provider is still working on as many paths as it allows. Try again later.
    #[error("too many paths are being dropped already for {site}")]
    TooManyInProgress {
        /// The site, such as the ID of a distribution.
        site: String,
    },
    /// The time given ran out. The provider carries on with what was started.
    #[error("the caches did not finish within {limit:?}: {message}")]
    TimedOut {
        /// The time given.
        limit: Duration,
        /// How far it got.
        message: String,
    },
    /// Any other failure.
    #[error("{message}")]
    Failed {
        /// What was attempted and what went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
}

impl CdnError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::TooManyInProgress { .. } | Self::TimedOut { .. } => true,
            Self::Failed { temporary, .. } => *temporary,
            Self::InvalidConfig(_) | Self::InvalidInput(_) => false,
        }
    }
}

impl From<CdnError> for crate::Error {
    fn from(error: CdnError) -> Self {
        Self::from_service("cdn", &error, error.is_temporary())
    }
}
