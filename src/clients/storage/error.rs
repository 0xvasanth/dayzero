//! Why a file could not be stored or read.

/// Errors from [`Storage`](crate::storage::Storage). None of them holds a key to the service, a
/// signed address or the content of a file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorageError {
    /// The settings cannot be used.
    #[error("invalid storage settings: {0}")]
    InvalidConfig(String),

    /// The call cannot be made like this. Nothing was sent.
    #[error("invalid use of the storage: {0}")]
    InvalidInput(String),

    /// The file does not exist.
    ///
    /// With `?` this is a 500 like the others, because a file that the app itself expects and does
    /// not find is a fault of the app. For a file that the caller picks, make it a 404:
    ///
    /// ```
    /// # use dayzero::{Error, storage::*};
    /// # async fn show(files: Storage) -> dayzero::Result<bytes::Bytes> {
    /// let picture = match files.get("pictures/42.png", 5 << 20).await {
    ///     Err(StorageError::NotFound(_)) => return Err(Error::not_found("picture")),
    ///     picture => picture?,
    /// };
    /// # Ok(picture)
    /// # }
    /// ```
    #[error("the file '{0}' does not exist")]
    NotFound(String),

    /// The bucket, or the folder for files on disk, does not exist.
    #[error(
        "the bucket or folder '{0}' does not exist: create it, or correct the `storage` settings"
    )]
    MissingBucket(String),

    /// The service does not accept the credentials, or they do not allow this.
    #[error("{operation} was refused: {message}")]
    Refused {
        /// What was attempted, such as `put 'bucket/key'`.
        operation: String,
        /// The reason that the service gives.
        message: String,
    },

    /// This provider cannot do that.
    #[error("{provider} does not have {what}")]
    Unsupported {
        /// The provider, such as `disk`.
        provider: &'static str,
        /// What it does not have.
        what: &'static str,
    },

    /// The file is larger than the caller allowed.
    #[error("the file '{key}' is larger than {max_bytes} bytes")]
    TooLarge {
        /// The key of the file.
        key: String,
        /// The limit it exceeds.
        max_bytes: usize,
    },

    /// The content to store could not be read to its end. Nothing was stored.
    #[error("could not read the content to store: {0}")]
    Content(String),

    /// The content comes from a request, and the request is wrong: the file is too large, did not
    /// arrive as a whole, or does not have the length that was announced. Or the app made the
    /// content of a stream with errors like this one.
    /// Nothing was stored, and the caller gets this error as the answer.
    #[error("could not read the content to store: {0}")]
    Request(crate::Error),

    /// The service could not be reached, or is overloaded.
    #[error("{operation} failed, the service is not available: {message}")]
    Unavailable {
        /// What was attempted.
        operation: String,
        /// What went wrong.
        message: String,
    },

    /// The service did not answer in time.
    #[error("{operation} took too long")]
    Timeout {
        /// What was attempted.
        operation: String,
    },

    /// Any other failure.
    #[error("{operation} failed: {message}")]
    Failed {
        /// What was attempted.
        operation: String,
        /// What went wrong.
        message: String,
    },
}

impl StorageError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Unavailable { .. } | Self::Timeout { .. } => true,
            // Another service that the content comes from.
            Self::Request(error) => error.status == 503,
            _ => false,
        }
    }
}

impl From<StorageError> for crate::Error {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::Request(error) => error,
            error => Self::from_service("storage", &error, error.is_temporary()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_whether_to_retry_and_keep_their_cause_out_of_the_answer() {
        let operation = || "get 'private/plan.pdf'".to_owned();
        let unavailable = StorageError::Unavailable {
            operation: operation(),
            message: "refused".into(),
        };
        let refused = StorageError::Refused {
            operation: operation(),
            message: "AccessDenied".into(),
        };
        let timeout = StorageError::Timeout {
            operation: operation(),
        };
        for (error, temporary) in [(unavailable, true), (timeout, true), (refused, false)] {
            assert_eq!(error.is_temporary(), temporary);
            let answer = crate::Error::from(error);
            assert_eq!(answer.status, if temporary { 503 } else { 500 });
            assert!(!answer.message.contains("plan"), "{}", answer.message);
        }
    }
}
