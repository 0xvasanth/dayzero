//! Uploads: one request for a small file, parts for a large one.

use std::time::Duration;

use aws_sdk_s3::Client;
use aws_sdk_s3::config::{Builder, RequestChecksumCalculation};
use aws_sdk_s3::error::ProvideErrorMetadata;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{ChecksumAlgorithm, CompletedMultipartUpload, CompletedPart};
use futures::TryStreamExt;

use crate::clients::providers::aws::{describe, longer_limits};
use crate::clients::storage::s3::S3;
use crate::clients::storage::s3::error::{failed, operation};
use crate::clients::storage::{Content, StorageError};

/// The slowest upload to allow for, in bytes per second.
const MIN_UPLOAD_RATE: u64 = 64 * 1024;
/// Size of each part of a large upload. S3 requires at least 5 MiB.
const PART_SIZE: usize = 8 * 1024 * 1024;
/// The most parts S3 allows in one upload.
const MAX_PARTS: usize = 10_000;

impl S3 {
    /// Holds at most one part in memory, about 8 MiB. Content of unknown length can have about
    /// 78 GiB; if the length is known, the parts grow with it, up to what S3 can store.
    ///
    /// If the content or the upload fails, or this call is dropped, the parts already sent are
    /// removed.
    pub(super) async fn upload(&self, key: &str, content: Content) -> Result<(), StorageError> {
        let mut upload = None;
        let result = self.send(key, content, &mut upload).await;
        if let (Err(_), Some(upload)) = (&result, &mut upload) {
            upload.abort().await;
            // Only now: if the caller leaves before the answer, dropping it aborts it again.
            upload.open = false;
        }
        result
    }

    /// `upload` is set once there is more than one part.
    async fn send(
        &self,
        key: &str,
        mut content: Content,
        upload: &mut Option<Upload>,
    ) -> Result<(), StorageError> {
        let content_type = content.content_type().to_owned();
        let part_size = part_size(content.length());
        let mut buffer = Vec::new();
        while let Some(piece) = content.try_next().await? {
            let mut piece = &piece[..];
            // Some stores require every part but the last to be the same size.
            while buffer.len() + piece.len() > part_size {
                let (now, later) = piece.split_at(part_size - buffer.len());
                buffer.extend_from_slice(now);
                piece = later;
                let part = std::mem::take(&mut buffer);
                match upload {
                    Some(upload) => upload.send_part(part).await?,
                    None => {
                        let started = self.start_upload(key, &content_type).await?;
                        upload.insert(started).send_part(part).await?;
                    }
                }
            }
            buffer.extend_from_slice(piece);
        }
        match upload {
            Some(upload) => {
                upload.send_part(buffer).await?;
                upload.complete().await
            }
            None => self.put_small(key, buffer, &content_type).await,
        }
    }

    async fn put_small(
        &self,
        key: &str,
        bytes: Vec<u8>,
        content_type: &str,
    ) -> Result<(), StorageError> {
        let limits = upload_limits(&self.client, bytes.len());
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .body(ByteStream::from(bytes))
            .customize()
            .config_override(limits)
            .send()
            .await
            .map_err(|error| failed("put", &self.bucket, key, &error))?;
        Ok(())
    }

    async fn start_upload(&self, key: &str, content_type: &str) -> Result<Upload, StorageError> {
        let started = self
            .client
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .set_checksum_algorithm(self.part_checksum())
            .send()
            .await
            .map_err(|error| failed("put", &self.bucket, key, &error))?;
        let id = started.upload_id.ok_or_else(|| StorageError::Failed {
            operation: operation("put", &self.bucket, key),
            message: "no upload id returned".into(),
        })?;
        Ok(Upload {
            client: self.client.clone(),
            bucket: self.bucket.clone(),
            key: key.into(),
            id,
            parts: Vec::new(),
            open: true,
        })
    }

    /// The checksum that the SDK adds to every part, but does not announce when the upload
    /// starts, which S3 asks for. A setting of the client or the machine turns it off.
    fn part_checksum(&self) -> Option<ChecksumAlgorithm> {
        match self.client.config().request_checksum_calculation() {
            Some(RequestChecksumCalculation::WhenRequired) => None,
            _ => Some(ChecksumAlgorithm::Crc32),
        }
    }
}

/// An upload in parts. S3 keeps, and charges for, the parts of one that is neither
/// completed nor aborted, so dropping it aborts it.
struct Upload {
    client: Client,
    bucket: String,
    key: String,
    id: String,
    parts: Vec<CompletedPart>,
    open: bool,
}

impl Upload {
    async fn send_part(&mut self, bytes: Vec<u8>) -> Result<(), StorageError> {
        let number = self.parts.len() + 1;
        if number > MAX_PARTS {
            return Err(StorageError::Failed {
                operation: operation("put", &self.bucket, &self.key),
                message: "the content is too long; with a known length, more fits".into(),
            });
        }
        let number = number as i32;
        let limits = upload_limits(&self.client, bytes.len());
        let sent = self
            .client
            .upload_part()
            .bucket(&self.bucket)
            .key(&self.key)
            .upload_id(&self.id)
            .part_number(number)
            .body(ByteStream::from(bytes))
            .customize()
            .config_override(limits)
            .send()
            .await
            .map_err(|error| failed("put", &self.bucket, &self.key, &error))?;
        self.parts.push(
            CompletedPart::builder()
                .part_number(number)
                .set_e_tag(sent.e_tag)
                .set_checksum_crc32(sent.checksum_crc32)
                .build(),
        );
        Ok(())
    }

    async fn complete(&mut self) -> Result<(), StorageError> {
        let parts = CompletedMultipartUpload::builder().set_parts(Some(self.parts.clone()));
        // Joining many parts can take S3 minutes.
        let limits = more_time(&self.client, Duration::from_secs(300));
        self.client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(&self.key)
            .upload_id(&self.id)
            .multipart_upload(parts.build())
            .customize()
            .config_override(limits)
            .send()
            .await
            .map_err(|error| failed("put", &self.bucket, &self.key, &error))?;
        self.open = false;
        Ok(())
    }

    fn abort(&self) -> impl Future<Output = ()> + Send + use<> {
        let operation = operation("put", &self.bucket, &self.key);
        let request = self
            .client
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(&self.key)
            .upload_id(&self.id);
        async move {
            if let Err(error) = request.send().await
                // Already gone, after a request whose answer nobody waited for.
                && error.code() != Some("NoSuchUpload")
            {
                let error = describe(&error);
                tracing::warn!(
                    operation,
                    error,
                    "could not remove the parts of a failed upload"
                );
            }
        }
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if self.open
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(self.abort());
        }
    }
}

/// Large enough that all of the content fits into the parts that S3 allows.
fn part_size(length: Option<u64>) -> usize {
    let needed = length.unwrap_or_default().div_ceil(MAX_PARTS as u64);
    usize::try_from(needed).unwrap_or(usize::MAX).max(PART_SIZE)
}

/// Time limits for a request with a body of `len` bytes.
fn upload_limits(client: &Client, len: usize) -> Builder {
    more_time(client, Duration::from_secs(len as u64 / MIN_UPLOAD_RATE))
}

/// The time limits of the client, with `extra` time for one request.
pub(super) fn more_time(client: &Client, extra: Duration) -> Builder {
    let limits = longer_limits(client.config().timeout_config(), extra);
    aws_sdk_s3::Config::builder().timeout_config(limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_grow_so_that_long_content_fits() {
        assert_eq!(part_size(None), PART_SIZE);
        assert_eq!(part_size(Some(1)), PART_SIZE);
        let most = 5 * 1024 * 1024 * 1024 * 1024_u64;
        let size = part_size(Some(most));
        assert!(size > PART_SIZE && size as u64 * MAX_PARTS as u64 >= most);
    }
}
