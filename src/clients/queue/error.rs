//! Why a job could not be sent or taken.

use crate::clients::queue::LeasedJob;

/// Errors from a [`Queue`](crate::queue::Queue). None of them quotes the content of a job.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum QueueError {
    /// The settings cannot be used.
    #[error("invalid queue settings: {0}")]
    InvalidConfig(String),

    /// These queues have to be created first. dayzero does not create them.
    #[error("these queues do not exist, create them first: {}", .0.join(", "))]
    Missing(Vec<String>),

    /// The service could not be reached. Trying again later may work.
    #[error("the queue is not available: {0}")]
    Unavailable(String),

    /// The lease has ended and another worker may have the job. Stop working on it.
    #[error("the lease of {0} has ended")]
    LeaseLost(String),

    /// The content of a job could not be turned into JSON, or the JSON not into the content.
    #[error("the content of the job does not fit: {0}")]
    Content(String),

    /// Any other failure.
    #[error("queue {operation} failed: {message}")]
    Failed {
        /// What was attempted, such as `send`.
        operation: &'static str,
        /// What went wrong.
        message: String,
    },
}

impl QueueError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    /// For a call that came after the end of the lease.
    pub(super) fn lease_lost(leased: &LeasedJob) -> Self {
        Self::LeaseLost(format!("job {}, try {}", leased.id, leased.tries))
    }
}

impl From<QueueError> for crate::Error {
    fn from(error: QueueError) -> Self {
        Self::from_service("queue", &error, error.is_temporary())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_whether_to_retry_and_keep_their_cause_out_of_the_answer() {
        for (error, temporary, status) in [
            (
                QueueError::Unavailable("10.0.0.7 refused".into()),
                true,
                503,
            ),
            (QueueError::LeaseLost("job 10.0.0.7".into()), false, 500),
        ] {
            assert_eq!(error.is_temporary(), temporary);
            let answer = crate::Error::from(error);
            assert_eq!(answer.status, status);
            assert!(!answer.message.contains("10.0.0.7"));
        }
    }

    #[test]
    fn every_missing_queue_is_named() {
        let error = QueueError::Missing(vec!["notes-a".into(), "notes-a-dlq".into()]);
        assert_eq!(
            error.to_string(),
            "these queues do not exist, create them first: notes-a, notes-a-dlq"
        );
    }
}
