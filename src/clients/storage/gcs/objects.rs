//! Single objects: storing, reading, looking up, changing and deleting.

use std::fmt::Display;

use bytes::Bytes;
use futures::{Stream, TryStreamExt, stream};
use reqwest::header::CONTENT_LENGTH;
use tokio::time::timeout;

use crate::clients::http::{HttpError, Response};
use crate::clients::providers::gcp::error::{check, read, refused};
use crate::clients::providers::gcp::{GcpError, shorten};
use crate::clients::storage::gcs::checksum::verified;
use crate::clients::storage::gcs::client::operation;
use crate::clients::storage::gcs::resource::Resource;
use crate::clients::storage::gcs::{Gcs, NewObject, ObjectInfo, ObjectUpdate};

impl Gcs {
    /// Upload an object, replacing any existing one.
    pub async fn put_object(
        &self,
        bucket: &str,
        key: &str,
        bytes: impl Into<Bytes>,
        new: impl Into<NewObject>,
    ) -> Result<ObjectInfo, GcpError> {
        let bytes = stream::iter([Ok::<_, String>(bytes.into())]);
        self.put_stream(bucket, key, bytes, new).await
    }

    /// Upload an object of any size from a stream, replacing any existing one. At most
    /// 8 MiB and one item of the stream are held in memory. The object appears once all of
    /// it has arrived, and not at all if the stream returns an error.
    ///
    /// The stream may pause for up to `timeout_secs`.
    pub async fn put_stream<E: Display>(
        &self,
        bucket: &str,
        key: &str,
        stream: impl Stream<Item = Result<Bytes, E>>,
        new: impl Into<NewObject>,
    ) -> Result<ObjectInfo, GcpError> {
        let operation = operation("put", bucket, key)?;
        if self.conditions.generation.is_some() {
            return Err(GcpError::InvalidInput(
                "an upload cannot choose its generation; use if_generation".into(),
            ));
        }
        self.upload(&operation, bucket, key, stream, new.into())
            .await
    }

    /// Download an object of at most `max_bytes` into memory. A larger one is an error and
    /// is not downloaded.
    pub async fn get_object(
        &self,
        bucket: &str,
        key: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, GcpError> {
        let operation = operation("get", bucket, key)?;
        let too_large = || GcpError::TooLarge {
            operation: operation.clone(),
            max_bytes,
        };
        let download = async {
            let response = self.open(&operation, bucket, key).await?;
            let size: Option<usize> = response
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|size| size.to_str().ok()?.parse().ok());
            if size.is_some_and(|size| size > max_bytes) {
                return Err(too_large());
            }
            let mut stream = std::pin::pin!(verified(operation.clone(), response));
            let mut contents = Vec::with_capacity(size.unwrap_or_default());
            while let Some(chunk) = stream.try_next().await? {
                if contents.len() + chunk.len() > max_bytes {
                    return Err(too_large());
                }
                contents.extend_from_slice(&chunk);
            }
            Ok(contents)
        };
        timeout(self.transfer_time(max_bytes), download)
            .await
            .unwrap_or_else(|_| {
                Err(GcpError::Http {
                    operation: operation.clone(),
                    error: HttpError::Timeout {
                        target: "GET object".into(),
                    },
                })
            })
    }

    /// Download an object of any size as a stream. If the contents do not match their
    /// checksum the last item is an error, so do not treat them as complete before the
    /// stream has ended.
    ///
    /// Objects stored with `Content-Encoding: gzip` arrive compressed, as stored.
    pub async fn get_stream(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<impl Stream<Item = Result<Bytes, GcpError>> + Send + use<>, GcpError> {
        let operation = operation("get", bucket, key)?;
        let response = self.open(&operation, bucket, key).await?;
        Ok(verified(operation, response))
    }

    pub(super) async fn open(
        &self,
        operation: &str,
        bucket: &str,
        key: &str,
    ) -> Result<Response, GcpError> {
        let response = self
            .gcp
            .get(self.object_url(bucket, key))
            .query(&[("alt", "media")])
            .query(&self.conditions.query())
            // Without this Google unpacks gzip, and the checksum no longer matches.
            .header("accept-encoding", "gzip")
            .send_streaming()
            .await
            .map_err(GcpError::http(operation))?;
        check_download(operation, response).await
    }

    /// Size, content type and other facts about an object.
    pub async fn object_info(&self, bucket: &str, key: &str) -> Result<ObjectInfo, GcpError> {
        let operation = operation("look up", bucket, key)?;
        let response = self
            .gcp
            .get(self.object_url(bucket, key))
            .query(&self.conditions.query())
            .send()
            .await
            .map_err(GcpError::http(&operation))?;
        read::<Resource>(&operation, response)
            .await?
            .into_info(&operation)
    }

    /// Change an object's metadata without uploading it again.
    pub async fn update_object(
        &self,
        bucket: &str,
        key: &str,
        update: &ObjectUpdate,
    ) -> Result<ObjectInfo, GcpError> {
        let operation = operation("update", bucket, key)?;
        let response = self
            .gcp
            .patch(self.object_url(bucket, key))
            .query(&self.conditions.query())
            .json(update)
            // Setting the same values again changes nothing.
            .repeatable()
            .send()
            .await
            .map_err(GcpError::http(&operation))?;
        read::<Resource>(&operation, response)
            .await?
            .into_info(&operation)
    }

    /// Delete an object. Deleting one that does not exist succeeds.
    pub async fn delete_object(&self, bucket: &str, key: &str) -> Result<(), GcpError> {
        let operation = operation("delete", bucket, key)?;
        let response = self
            .gcp
            .delete(self.object_url(bucket, key))
            .query(&self.conditions.query())
            .send()
            .await
            .map_err(GcpError::http(&operation))?;
        match check(&operation, response).await {
            Ok(_) => Ok(()),
            // The bucket's absence has the same status and code.
            Err(GcpError::Api {
                status: 404,
                message,
                ..
            }) if !message.starts_with("The specified bucket") => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// Like [`check`], for the one call whose failures Google explains in plain text.
async fn check_download(operation: &str, response: Response) -> Result<Response, GcpError> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let body = response.bytes().await.unwrap_or_default();
    let mut error = refused(operation, status, &body);
    if let GcpError::Api { message, .. } = &mut error
        && message.is_empty()
        // A proxy's page is left out.
        && !body.contains(&b'<')
    {
        *message = shorten(String::from_utf8_lossy(&body).trim());
    }
    Err(error)
}
