//! Cloud Storage as the storage of an app.

use std::time::Duration;

use async_trait::async_trait;
use futures::TryStreamExt;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderName};

use crate::clients::http::HttpError;
use crate::clients::providers::gcp::GcpError;
use crate::clients::storage::content::{STALLED, incomplete};
use crate::clients::storage::gcs::checksum::verified;
use crate::clients::storage::gcs::client::operation;
use crate::clients::storage::gcs::{Gcs, NewObject};
use crate::clients::storage::{Content, FileInfo, FilePage, StorageError, StorageProvider, input};

#[async_trait]
impl StorageProvider for Gcs {
    async fn put(&self, key: &str, content: Content) -> Result<(), StorageError> {
        let new = NewObject::from(content.content_type());
        let stalled = incomplete(content.is_uploaded, STALLED);
        // The client only keeps the text of an error.
        let mut broken = None;
        let pieces = content.map_err(|error| broken.insert(error).to_string());
        let stored = self.put_stream(self.bucket()?, key, pieces, new).await;
        match (stored, broken) {
            (Ok(_), _) => Ok(()),
            (Err(_), Some(error)) => Err(error),
            // The limit that this client has for a pause can be the shorter one.
            (Err(GcpError::Source { .. }), None) => Err(stalled),
            (Err(error), None) => Err(self.failed("", error)),
        }
    }

    async fn read(&self, key: &str) -> Result<Content, StorageError> {
        let bucket = self.bucket()?;
        let failed = |error| self.failed(key, error);
        let operation = operation("get", bucket, key).map_err(failed)?;
        let response = self.open(&operation, bucket, key).await.map_err(failed)?;
        let header = |name: HeaderName| {
            let value = response.headers().get(name)?.to_str().ok()?;
            Some(value.to_owned())
        };
        let length = header(CONTENT_LENGTH).and_then(|length| length.parse().ok());
        let content_type = header(CONTENT_TYPE);

        let missing = (self.bucket.clone(), key.to_owned());
        let pieces = verified(operation, response)
            .map_err(move |error| convert(&missing.0, &missing.1, error));
        let mut content = Content::of(pieces);
        if let Some(length) = length {
            content = content.with_length(length);
        }
        if let Some(content_type) = content_type {
            content = content.with_type(content_type);
        }
        Ok(content)
    }

    async fn info(&self, key: &str) -> Result<FileInfo, StorageError> {
        let found = self.object_info(self.bucket()?, key).await;
        let found = found.map_err(|error| self.failed(key, error))?;
        Ok(FileInfo {
            content_type: found.content_type,
            last_modified: found.last_modified,
            ..FileInfo::new(found.key, found.size)
        })
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        let deleted = self.delete_object(self.bucket()?, key).await;
        deleted.map_err(|error| self.failed("", error))
    }

    async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<FilePage, StorageError> {
        let page = self
            .list_objects(self.bucket()?, prefix, cursor, limit)
            .await
            .map_err(|error| self.failed("", error))?;
        let files = page.objects.into_iter().map(|object| FileInfo {
            last_modified: object.last_modified,
            ..FileInfo::new(object.key, object.size)
        });
        Ok(FilePage::new(files.collect(), page.next))
    }

    async fn download_url(&self, key: &str, valid_for: Duration) -> Result<String, StorageError> {
        let signed = self.presigned_get(self.bucket()?, key, valid_for).await;
        signed.map_err(|error| self.failed("", error))
    }

    async fn upload_url(
        &self,
        key: &str,
        content_type: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError> {
        let signed = self
            .presigned_put(self.bucket()?, key, content_type, valid_for)
            .await;
        signed.map_err(|error| self.failed("", error))
    }

    fn public_url(&self, key: &str) -> Result<String, StorageError> {
        if !self.public_base_url.is_empty() {
            return Ok(input::address(&self.public_base_url, key));
        }
        let base = format!("{}/{}", self.gcp.config.storage_url, self.bucket()?);
        Ok(input::address(&base, key))
    }

    /// Lists the bucket, because looking at the bucket itself needs a role that an app which
    /// only uses files does not have.
    async fn check(&self) -> Result<(), StorageError> {
        self.list("", None, 1).await.map(|_| ())
    }
}

impl Gcs {
    fn bucket(&self) -> Result<&str, StorageError> {
        if self.bucket.is_empty() {
            return Err(StorageError::InvalidConfig(
                "no bucket is chosen: set `bucket`, or call `in_bucket`".into(),
            ));
        }
        Ok(&self.bucket)
    }

    /// `key` is empty for calls where only the bucket can be missing.
    fn failed(&self, key: &str, error: GcpError) -> StorageError {
        convert(&self.bucket, key, error)
    }
}

fn convert(bucket: &str, key: &str, error: GcpError) -> StorageError {
    let temporary = error.is_temporary();
    match error {
        GcpError::InvalidConfig(problem) => StorageError::InvalidConfig(problem),
        GcpError::InvalidInput(problem) => StorageError::InvalidInput(problem),
        // A missing object and a missing bucket have the same status and code.
        GcpError::Api {
            status: 404,
            message,
            ..
        } if key.is_empty() || message.starts_with("The specified bucket") => {
            StorageError::MissingBucket(bucket.into())
        }
        GcpError::Api { status: 404, .. } => StorageError::NotFound(key.into()),
        GcpError::Api {
            operation,
            status,
            code,
            message,
        } => {
            let message = format!("HTTP {status} {code}: {message}");
            match status {
                401 | 403 => StorageError::Refused { operation, message },
                _ if temporary => StorageError::Unavailable { operation, message },
                _ => StorageError::Failed { operation, message },
            }
        }
        GcpError::Http { operation, error } => {
            let message = error.to_string();
            match error {
                HttpError::Timeout { .. } => StorageError::Timeout { operation },
                _ if temporary => StorageError::Unavailable { operation, message },
                HttpError::Credentials { .. } => StorageError::Refused { operation, message },
                _ => StorageError::Failed { operation, message },
            }
        }
        GcpError::Corrupt { operation, message } => StorageError::Failed { operation, message },
        other => StorageError::Failed {
            operation: format!("a call for the bucket '{bucket}'"),
            message: other.to_string(),
        },
    }
}
