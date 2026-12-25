//! What a failed call to S3 means.

use std::error::Error;

use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};

use crate::clients::providers::aws::{describe, is_unavailable};
use crate::clients::storage::StorageError;

/// What a failed call means. `key` is empty for calls that are about the bucket.
pub(super) fn failed<E>(verb: &str, bucket: &str, key: &str, error: &SdkError<E>) -> StorageError
where
    E: ProvideErrorMetadata + Error + 'static,
{
    let operation = operation(verb, bucket, key);
    let status = error.raw_response().map(|raw| raw.status().as_u16());
    match (error.code(), status) {
        (Some("NoSuchBucket"), _) => return StorageError::MissingBucket(bucket.into()),
        (Some("NoSuchKey" | "NotFound"), _) if !key.is_empty() => {
            return StorageError::NotFound(key.into());
        }
        (_, Some(404)) if key.is_empty() => return StorageError::MissingBucket(bucket.into()),
        _ => {}
    }
    if is_timeout(error) {
        return StorageError::Timeout { operation };
    }
    let message = describe(error);
    if is_unavailable(error) {
        return StorageError::Unavailable { operation, message };
    }
    if matches!(status, Some(401 | 403)) {
        return StorageError::Refused { operation, message };
    }
    StorageError::Failed { operation, message }
}

/// How errors and logs name a call.
pub(super) fn operation(verb: &str, bucket: &str, key: &str) -> String {
    match key {
        "" => format!("{verb} '{bucket}'"),
        key => format!("{verb} '{bucket}/{key}'"),
    }
}

fn is_timeout<E>(error: &SdkError<E>) -> bool {
    match error {
        SdkError::TimeoutError(_) => true,
        SdkError::DispatchFailure(failure) => failure.is_timeout(),
        _ => false,
    }
}
