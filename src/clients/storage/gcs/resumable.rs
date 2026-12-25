//! Large uploads: a session that takes one piece after the other, and resumes after a failure.

use std::{fmt::Display, time::Duration};

use bytes::Bytes;
use futures::Stream;
use reqwest::header::{CONTENT_RANGE, LOCATION, RANGE};
use serde_json::Value;
use tokio::time::sleep;

use crate::clients::providers::gcp::GcpError;
use crate::clients::providers::gcp::error::{check, read};
use crate::clients::storage::gcs::resource::Resource;
use crate::clients::storage::gcs::source::{PIECE, Source};
use crate::clients::storage::gcs::{Gcs, ObjectInfo};
use crate::runtime::backoff;

/// How often to try again when an upload makes no progress.
const MAX_RETRIES: u32 = 5;
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(16);

/// What the server has of a piece after a request.
enum Progress {
    /// This many bytes of the whole upload.
    Stored(u64),
    Finished(Box<ObjectInfo>),
}

impl Gcs {
    /// Google discards what was sent if the upload is never finished, so there is nothing
    /// to clean up when this fails or is dropped.
    pub(super) async fn put_large<S, E>(
        &self,
        operation: &str,
        bucket: &str,
        description: &Value,
        source: &mut Source<'_, S>,
    ) -> Result<ObjectInfo, GcpError>
    where
        S: Stream<Item = Result<Bytes, E>>,
        E: Display,
    {
        let response = self
            .gcp
            .post(self.bucket_url("upload/storage", bucket))
            .query(&[("uploadType", "resumable")])
            .query(&self.conditions.query())
            .json(description)
            // A second session does no harm.
            .repeatable()
            .send()
            .await
            .map_err(GcpError::http(operation))?;
        let response = check(operation, response).await?;
        // Whoever knows this URL can write the object, so it must not reach any message.
        let session = response
            .headers()
            .get(LOCATION)
            .and_then(|url| url.to_str().ok())
            .ok_or_else(|| GcpError::corrupt(operation, "the reply has no upload URL"))?
            .to_owned();

        let mut offset = 0;
        loop {
            source.fill().await?;
            // Never empty, because more than one piece is read ahead.
            let last = source.ended && source.buffer.len() <= PIECE;
            let size = source.buffer.len().min(PIECE);
            let piece = source.buffer.split_to(size).freeze();
            let end = offset + size as u64;
            let total = last.then_some(end);
            let finished = self
                .send_piece(operation, &session, offset, &piece, total)
                .await?;
            match finished {
                Some(info) => return Ok(info),
                None => offset = end,
            }
        }
    }

    /// Send one piece until the server has all of it. Returns the object after the last
    /// piece, which is the one with a `total`.
    async fn send_piece(
        &self,
        operation: &str,
        session: &str,
        start: u64,
        piece: &Bytes,
        total: Option<u64>,
    ) -> Result<Option<ObjectInfo>, GcpError> {
        let end = start + piece.len() as u64;
        let total_text = total.map_or("*".to_owned(), |total| total.to_string());
        let mut offset = start;
        let mut retry = 0;
        let mut unsure = false;
        loop {
            // After a failure, ask what arrived before sending the rest.
            let (range, body) = if unsure || offset == end {
                (format!("bytes */{total_text}"), Bytes::new())
            } else {
                let rest = usize::try_from(offset - start).unwrap_or_default();
                let range = format!("bytes {offset}-{}/{total_text}", end - 1);
                (range, piece.slice(rest..))
            };
            let failure = match self.send_range(operation, session, range, body).await {
                Ok(Progress::Finished(info)) if total.is_some() => return Ok(Some(*info)),
                Ok(Progress::Stored(stored)) if (offset..=end).contains(&stored) => {
                    if stored == end && total.is_none() {
                        return Ok(None);
                    }
                    let progress = stored > offset;
                    offset = stored;
                    if progress || unsure {
                        unsure = false;
                        if progress {
                            retry = 0;
                        }
                        continue;
                    }
                    GcpError::corrupt(operation, "the server stores nothing of what is sent")
                }
                Ok(_) => return Err(lost(operation)),
                // The session is missing, and not the bucket.
                Err(error) if error.is_not_found() => return Err(lost(operation)),
                Err(error) if !error.is_temporary() => return Err(error),
                Err(error) => error,
            };
            if retry >= MAX_RETRIES {
                return Err(failure);
            }
            tracing::warn!(error = %failure, retry, "upload interrupted, resuming");
            sleep(backoff(retry, FIRST_RETRY_DELAY, MAX_RETRY_DELAY)).await;
            retry += 1;
            unsure = true;
        }
    }

    async fn send_range(
        &self,
        operation: &str,
        session: &str,
        range: String,
        body: Bytes,
    ) -> Result<Progress, GcpError> {
        // The session URL is the credential, so no token is sent.
        let response = self
            .gcp
            .client()
            .put(session)
            .header(CONTENT_RANGE, range)
            .timeout(self.transfer_time(body.len()))
            .body(body)
            .no_retries()
            .send()
            .await
            .map_err(GcpError::http(operation))?;
        if response.status().as_u16() == 308 {
            // `bytes=0-99`, or no header if nothing is stored.
            let stored = match response.headers().get(RANGE) {
                None => 0,
                Some(range) => range
                    .to_str()
                    .ok()
                    .and_then(|range| range.rsplit_once('-')?.1.parse::<u64>().ok())
                    .and_then(|last| last.checked_add(1))
                    .ok_or_else(|| {
                        GcpError::corrupt(operation, "the reply has a malformed range")
                    })?,
            };
            return Ok(Progress::Stored(stored));
        }
        let info = read::<Resource>(operation, response)
            .await?
            .into_info(operation)?;
        Ok(Progress::Finished(Box::new(info)))
    }
}

fn lost(operation: &str) -> GcpError {
    GcpError::corrupt(operation, "the server lost track of the upload")
}
