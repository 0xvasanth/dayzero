//! Turning SQS errors into ours.

use aws_sdk_sqs::error::{ProvideErrorMetadata, SdkError};

use crate::clients::providers::aws::{describe, is_unavailable};
use crate::clients::queue::{LeasedJob, QueueError};

pub(super) fn queue_error<E>(
    operation: &'static str,
    queue: &str,
    error: &SdkError<E>,
) -> QueueError
where
    E: ProvideErrorMetadata + std::error::Error + 'static,
{
    let message = format!("{queue}: {}", describe(error));
    if error.code().is_some_and(is_missing) {
        QueueError::Missing(vec![queue.to_owned()])
    } else if is_unavailable(error) {
        QueueError::Unavailable(message)
    } else {
        QueueError::Failed { operation, message }
    }
}

/// Like [`queue_error`] for a call about one job. SQS has several ways to say that its receipt
/// is no longer good.
pub(super) fn settle_error<E>(
    operation: &'static str,
    queue: &str,
    leased: &LeasedJob,
    error: &SdkError<E>,
) -> QueueError
where
    E: ProvideErrorMetadata + std::error::Error + 'static,
{
    let code = error.code().unwrap_or_default();
    let text = error.message().unwrap_or_default();
    let lost = code.ends_with("MessageNotInflight")
        || code.ends_with("ReceiptHandleIsInvalid")
        || (code.ends_with("InvalidParameterValue")
            && (text.contains("receipt handle has expired")
                || text.contains("Message does not exist")));
    if lost {
        QueueError::lease_lost(leased)
    } else {
        queue_error(operation, queue, error)
    }
}

/// `QueueDoesNotExist`, or `AWS.SimpleQueueService.NonExistentQueue` in the older protocol.
fn is_missing(code: &str) -> bool {
    code.ends_with("QueueDoesNotExist") || code.ends_with("NonExistentQueue")
}
