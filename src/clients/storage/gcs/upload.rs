//! Uploads: one request for small objects, a resumable session for the rest.

use std::{fmt::Display, pin::pin};

use bytes::{Bytes, BytesMut};
use futures::{Stream, StreamExt};
use serde_json::Value;
use uuid::Uuid;

use crate::clients::providers::gcp::GcpError;
use crate::clients::providers::gcp::error::read;
use crate::clients::storage::gcs::checksum::write_crc32c;
use crate::clients::storage::gcs::resource::Resource;
use crate::clients::storage::gcs::source::{PIECE, Source};
use crate::clients::storage::gcs::{Conditions, Gcs, NewObject, ObjectInfo};

impl Gcs {
    pub(super) async fn upload<E: Display>(
        &self,
        operation: &str,
        bucket: &str,
        key: &str,
        stream: impl Stream<Item = Result<Bytes, E>>,
        new: NewObject,
    ) -> Result<ObjectInfo, GcpError> {
        let mut source = Source {
            operation,
            stream: pin!(stream.fuse()),
            pause: self.transfer_time(0),
            buffer: BytesMut::new(),
            checksum: 0,
            ended: false,
        };
        let mut description = serde_json::to_value(&new).unwrap_or_default();
        description["name"] = key.into();

        source.fill().await?;
        let info = if source.ended && source.buffer.len() <= PIECE {
            // Lets Google refuse damaged contents before the object exists.
            description["crc32c"] = write_crc32c(source.checksum).into();
            let contents = source.buffer.split().freeze();
            self.put_small(
                operation,
                bucket,
                &description,
                &new.content_type,
                &contents,
            )
            .await?
        } else {
            self.put_large(operation, bucket, &description, &mut source)
                .await?
        };

        if info.crc32c.is_some_and(|stored| stored != source.checksum) {
            // Delete exactly what was just written, and nothing newer.
            let written = self.when(Conditions {
                generation: Some(info.generation),
                ..Conditions::default()
            });
            if let Err(error) = written.delete_object(bucket, key).await {
                tracing::error!(%error, "could not delete a damaged upload");
            }
            return Err(GcpError::corrupt(
                operation,
                "the stored contents do not match what was sent",
            ));
        }
        Ok(info)
    }

    async fn put_small(
        &self,
        operation: &str,
        bucket: &str,
        description: &Value,
        content_type: &str,
        contents: &[u8],
    ) -> Result<ObjectInfo, GcpError> {
        if content_type.contains(['\r', '\n']) {
            return Err(GcpError::InvalidInput(
                "the content type has a line break".into(),
            ));
        }
        let boundary = Uuid::new_v4().simple().to_string();
        let head = format!(
            "--{boundary}\r\ncontent-type: application/json; charset=UTF-8\r\n\r\n\
             {description}\r\n--{boundary}\r\ncontent-type: {content_type}\r\n\r\n"
        );
        let tail = format!("\r\n--{boundary}--\r\n");
        let body = [head.as_bytes(), contents, tail.as_bytes()].concat();

        let response = self
            .gcp
            .post(self.bucket_url("upload/storage", bucket))
            .query(&[("uploadType", "multipart")])
            .query(&self.conditions.query())
            .header(
                "content-type",
                format!("multipart/related; boundary={boundary}"),
            )
            .timeout(self.transfer_time(body.len()))
            .body(body)
            // Replaces the whole object, as a PUT would.
            .repeatable()
            .send()
            .await
            .map_err(GcpError::http(operation))?;
        read::<Resource>(operation, response)
            .await?
            .into_info(operation)
    }
}
