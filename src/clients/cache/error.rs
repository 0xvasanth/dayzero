//! Why the cache could not answer.

/// Errors from a [`Cache`](crate::cache::Cache). None of them quotes a key or a value.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CacheError {
    /// The settings cannot be used.
    #[error("invalid cache settings: {0}")]
    InvalidConfig(String),

    /// The service could not be reached or did not answer in time. Trying again later may work.
    #[error("the cache is not available: {0}")]
    Unavailable(String),

    /// The value could not be turned into JSON.
    #[error("the value cannot be cached: {0}")]
    Value(String),

    /// Any other failure.
    #[error("cache {operation} failed: {message}")]
    Failed {
        /// What was attempted, such as `get`.
        operation: &'static str,
        /// What went wrong.
        message: String,
    },
}

impl CacheError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }
}

impl From<CacheError> for crate::Error {
    fn from(error: CacheError) -> Self {
        Self::from_service("cache", &error, error.is_temporary())
    }
}
