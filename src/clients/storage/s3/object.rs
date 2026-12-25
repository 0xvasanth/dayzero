//! Single files: reading, looking up, copying and deleting.

use std::time::Duration;

use aws_sdk_s3::primitives::DateTime;
use futures::stream;
use jiff::Timestamp;

use crate::clients::providers::aws::describe;
use crate::clients::storage::s3::S3;
use crate::clients::storage::s3::error::{failed, operation};
use crate::clients::storage::s3::upload::more_time;
use crate::clients::storage::{Content, FileInfo, StorageError, input};

impl S3 {
    /// Copy a file to `to_key` in the bucket `to_bucket`, replacing any file there. S3 allows
    /// at most 5 GiB. The copy must finish within 60 seconds. If the app built the SDK client, that
    /// is 50 seconds more than the client allows for one attempt.
    pub async fn copy(&self, key: &str, to_bucket: &str, to_key: &str) -> Result<(), StorageError> {
        let limits = more_time(&self.client, Duration::from_secs(50));
        self.client
            .copy_object()
            .copy_source(format!("{}/{}", self.bucket, input::encode(key)))
            .bucket(to_bucket)
            .key(to_key)
            .customize()
            .config_override(limits)
            .send()
            .await
            .map_err(|error| match failed("copy", &self.bucket, key, &error) {
                // S3 does not say which of the two it means.
                StorageError::MissingBucket(_) => StorageError::Failed {
                    operation: format!(
                        "{} to '{to_bucket}/{to_key}'",
                        operation("copy", &self.bucket, key)
                    ),
                    message: describe(&error),
                },
                error => error,
            })?;
        Ok(())
    }

    /// The content ends with an error if the store stops sending for about 20 seconds.
    pub(super) async fn open(&self, key: &str) -> Result<Content, StorageError> {
        let request = self.client.get_object().bucket(&self.bucket).key(key);
        let object = request
            .send()
            .await
            .map_err(|error| failed("get", &self.bucket, key, &error))?;
        let length = object.content_length;
        let content_type = object.content_type;
        let operation = operation("get", &self.bucket, key);
        let pieces = stream::try_unfold((object.body, operation), |(mut body, operation)| async {
            match body.try_next().await {
                Ok(piece) => Ok(piece.map(|piece| (piece, (body, operation)))),
                Err(error) => Err(StorageError::Unavailable {
                    operation,
                    message: error.to_string(),
                }),
            }
        });
        let mut content = Content::of(pieces);
        if let Some(length) = length.and_then(|length| u64::try_from(length).ok()) {
            content = content.with_length(length);
        }
        if let Some(content_type) = content_type {
            content = content.with_type(content_type);
        }
        Ok(content)
    }

    pub(super) async fn look_up(&self, key: &str) -> Result<FileInfo, StorageError> {
        let request = self.client.head_object().bucket(&self.bucket).key(key);
        let found = request
            .send()
            .await
            .map_err(|error| failed("look up", &self.bucket, key, &error))?;
        Ok(FileInfo {
            content_type: found.content_type,
            last_modified: found.last_modified.as_ref().and_then(timestamp),
            ..FileInfo::new(key, size(found.content_length))
        })
    }

    pub(super) async fn remove(&self, key: &str) -> Result<(), StorageError> {
        let request = self.client.delete_object().bucket(&self.bucket).key(key);
        match request.send().await {
            Ok(_) => Ok(()),
            // Some stores say so, where S3 itself succeeds.
            Err(error) => match failed("delete", &self.bucket, key, &error) {
                StorageError::NotFound(_) => Ok(()),
                error => Err(error),
            },
        }
    }
}

pub(super) fn size(size: Option<i64>) -> u64 {
    size.and_then(|size| u64::try_from(size).ok())
        .unwrap_or_default()
}

pub(super) fn timestamp(time: &DateTime) -> Option<Timestamp> {
    Timestamp::new(time.secs(), i32::try_from(time.subsec_nanos()).ok()?).ok()
}
