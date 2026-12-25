//! Why a call to Google Cloud failed.

use serde::{Deserialize, de::DeserializeOwned};

use crate::clients::http::{HttpError, Response, is_temporary_status};
use crate::clients::providers::gcp::shorten;

/// Errors from the Google Cloud clients. Messages never contain tokens, keys, signed URLs
/// or contents.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GcpError {
    /// The settings cannot be used.
    #[error("invalid gcp settings: {0}")]
    InvalidConfig(String),
    /// The input cannot be used. Nothing was sent.
    #[error("invalid gcp input: {0}")]
    InvalidInput(String),
    /// There were no credentials, or Google could not be reached.
    #[error("{operation} failed: {error}")]
    Http {
        /// What was attempted, such as `put 'bucket/key'`.
        operation: String,
        /// What went wrong.
        error: HttpError,
    },
    /// Google refused the request.
    #[error("{operation} failed: HTTP {status} {code}: {message}")]
    Api {
        /// What was attempted.
        operation: String,
        /// HTTP status.
        status: u16,
        /// Google's name for the problem, such as `PERMISSION_DENIED`. May be empty.
        code: String,
        /// Google's explanation. May be empty.
        message: String,
    },
    /// The object is larger than the caller allowed.
    #[error("{operation} failed: larger than {max_bytes} bytes")]
    TooLarge {
        /// What was attempted.
        operation: String,
        /// The limit it exceeds.
        max_bytes: usize,
    },
    /// The data does not match its checksum, or a reply is incomplete.
    #[error("{operation} failed: {message}")]
    Corrupt {
        /// What was attempted.
        operation: String,
        /// What does not match.
        message: String,
    },
    /// The stream being uploaded failed or stopped sending.
    #[error("{operation} failed: could not read the data to upload: {message}")]
    Source {
        /// What was attempted.
        operation: String,
        /// What went wrong.
        message: String,
    },
}

impl GcpError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Http { error, .. } => error.is_temporary(),
            Self::Api { status, .. } => is_temporary_status(*status),
            _ => false,
        }
    }

    /// The HTTP status, if Google refused the request.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Whether the thing asked for does not exist.
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }

    /// Whether a condition did not hold.
    pub fn is_condition_failed(&self) -> bool {
        self.status() == Some(412)
    }

    pub(crate) fn http(operation: &str) -> impl FnOnce(HttpError) -> Self + use<> {
        let operation = operation.to_owned();
        move |error| Self::Http { operation, error }
    }

    pub(crate) fn corrupt(operation: &str, message: &str) -> Self {
        Self::Corrupt {
            operation: operation.into(),
            message: message.into(),
        }
    }
}

impl From<GcpError> for crate::Error {
    fn from(error: GcpError) -> Self {
        Self::from_service("gcp", &error, error.is_temporary())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Envelope {
    error: ApiError,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ApiError {
    status: String,
    message: String,
    errors: Vec<Detail>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Detail {
    reason: String,
}

/// Turn a failure status into an error, with Google's explanation if there is one.
pub(crate) async fn check(operation: &str, response: Response) -> Result<Response, GcpError> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let body = response.bytes().await.unwrap_or_default();
    Err(refused(operation, status, &body))
}

/// What a failure status means, with the explanation in `body` if Google wrote it.
pub(crate) fn refused(operation: &str, status: u16, body: &[u8]) -> GcpError {
    // Anything but Google's own error format, such as a proxy's page, is left out.
    let error = serde_json::from_slice::<Envelope>(body)
        .unwrap_or_default()
        .error;
    let reason = error.errors.into_iter().next().unwrap_or_default().reason;
    let code = if error.status.is_empty() {
        reason
    } else {
        error.status
    };
    GcpError::Api {
        operation: operation.into(),
        status,
        code: shorten(&code),
        message: shorten(&error.message),
    }
}

/// Check the status and read a JSON reply.
pub(crate) async fn read<T: DeserializeOwned>(
    operation: &str,
    response: Response,
) -> Result<T, GcpError> {
    let response = check(operation, response).await?;
    response.json().await.map_err(GcpError::http(operation))
}
