//! Why a call to Redis failed.

use redis::{ErrorKind, ServerErrorKind};

/// Errors from [`Redis`](crate::redis::Redis). Messages name the operation, not the key, because keys
/// can hold session tokens and the like.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RedisError {
    /// The settings cannot be used.
    #[error("invalid redis settings: {0}")]
    InvalidConfig(String),
    /// No connection could be opened.
    #[error("redis connection to {address} failed: {message}")]
    Connect {
        /// Host and port, or socket path.
        address: String,
        /// What went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
    /// A command failed.
    #[error("redis {operation} failed: {message}")]
    Command {
        /// The operation that failed, such as `get`.
        operation: &'static str,
        /// What went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
}

impl RedisError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::InvalidConfig(_) => false,
            Self::Connect { temporary, .. } | Self::Command { temporary, .. } => *temporary,
        }
    }

    pub(super) fn command(operation: &'static str) -> impl FnOnce(redis::RedisError) -> Self {
        move |error| Self::Command {
            operation,
            message: describe(&error),
            temporary: is_unavailable(&error),
        }
    }
}

impl From<RedisError> for crate::Error {
    fn from(error: RedisError) -> Self {
        Self::from_service("redis", &error, error.is_temporary())
    }
}

/// Describe an error. The text of one about the reply itself quotes the stored value, so it is
/// replaced.
pub(crate) fn describe(error: &redis::RedisError) -> String {
    match error.kind() {
        // `Parse` is also a value that does not fit the type the caller wants.
        ErrorKind::Parse | ErrorKind::UnexpectedReturnType => {
            "the reply had an unexpected type".into()
        }
        _ => error.to_string(),
    }
}

/// Whether Redis could not be reached or is not ready yet, so that trying again may work.
pub(crate) fn is_unavailable(error: &redis::RedisError) -> bool {
    error.is_io_error()
        || matches!(
            error.kind(),
            ErrorKind::Server(
                ServerErrorKind::BusyLoading
                    | ServerErrorKind::MasterDown
                    | ServerErrorKind::ReadOnly
                    | ServerErrorKind::TryAgain
                    | ServerErrorKind::ClusterDown
            )
        )
}
