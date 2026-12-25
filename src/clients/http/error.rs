//! What can go wrong, without quoting an address or a body.

use crate::error::with_sources;

/// Errors from [`Http`](crate::http::Http).
///
/// Messages name the method and host only. Paths and queries are left out because they
/// can hold tokens, and so are headers and bodies.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum HttpError {
    /// The settings cannot be used.
    #[error("invalid http settings: {0}")]
    InvalidConfig(String),
    /// The request could not be built, for example because of a malformed URL.
    #[error("invalid http request: {0}")]
    InvalidRequest(String),
    /// The credentials for the request could not be obtained.
    #[error("{target}: no credentials: {message}")]
    Credentials {
        /// Method and host.
        target: String,
        /// What went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
    /// The call took longer than its time limit.
    #[error("{target}: timed out")]
    Timeout {
        /// Method and host.
        target: String,
    },
    /// The connection could not be opened, or broke.
    #[error("{target}: {message}")]
    Connection {
        /// Method and host.
        target: String,
        /// What went wrong.
        message: String,
    },
    /// The circuit breaker is refusing calls to this host.
    #[error("{target}: not called, because the host keeps failing")]
    CircuitOpen {
        /// Method and host.
        target: String,
    },
    /// The status was not a success. From
    /// [`error_for_status`](crate::http::Response::error_for_status).
    #[error("{target}: HTTP {status}")]
    Status {
        /// Method and host.
        target: String,
        /// Status code.
        status: u16,
    },
    /// The response is larger than `max_response_bytes`.
    #[error("{target}: the response is larger than {limit} bytes")]
    TooLarge {
        /// Method and host.
        target: String,
        /// The limit.
        limit: u64,
    },
    /// The response is not the expected JSON.
    #[error("{target}: unexpected response: {message}")]
    Decode {
        /// Method and host.
        target: String,
        /// Where the problem is, without quoting the response.
        message: String,
    },
}

impl HttpError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Timeout { .. } | Self::Connection { .. } | Self::CircuitOpen { .. } => true,
            Self::Credentials { temporary, .. } => *temporary,
            Self::Status { status, .. } => is_temporary_status(*status),
            _ => false,
        }
    }

    /// Turn an error from sending or reading into ours.
    pub(super) fn transport(target: &str, error: reqwest::Error) -> Self {
        let target = target.to_owned();
        if error.is_timeout() && !error.is_connect() {
            return Self::Timeout { target };
        }
        Self::Connection {
            target,
            message: with_sources(&error.without_url()),
        }
    }

    /// Turn an error from building a request into ours.
    pub(super) fn build(error: reqwest::Error) -> Self {
        Self::InvalidRequest(with_sources(&error.without_url()))
    }
}

/// Whether a status means that the server is overloaded or down for now.
pub(crate) fn is_temporary_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

impl From<HttpError> for crate::Error {
    fn from(error: HttpError) -> Self {
        Self::from_service("http", &error, error.is_temporary())
    }
}
