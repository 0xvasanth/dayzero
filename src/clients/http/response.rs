//! Reading an answer.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures::{Stream, TryStreamExt};
use reqwest::{StatusCode, header::HeaderMap};
use serde::de::DeserializeOwned;
use tokio::time::timeout;

use crate::clients::http::HttpError;

/// A response whose body has not been read yet.
pub struct Response {
    inner: reqwest::Response,
    target: String,
    max_bytes: u64,
    read_timeout: Duration,
}

impl Response {
    pub(super) fn new(
        inner: reqwest::Response,
        target: String,
        max_bytes: u64,
        read_timeout: Duration,
    ) -> Self {
        Self {
            inner,
            target,
            max_bytes,
            read_timeout,
        }
    }

    /// The status.
    pub fn status(&self) -> StatusCode {
        self.inner.status()
    }

    /// The headers.
    pub fn headers(&self) -> &HeaderMap {
        self.inner.headers()
    }

    /// Turn any status outside 200 to 299 into [`HttpError::Status`]. To use the body of a
    /// failure, look at [`status`](Self::status) instead.
    pub fn error_for_status(self) -> Result<Self, HttpError> {
        if self.status().is_success() {
            return Ok(self);
        }
        Err(HttpError::Status {
            status: self.status().as_u16(),
            target: self.target,
        })
    }

    /// Read the body, up to `max_response_bytes`.
    pub async fn bytes(self) -> Result<Bytes, HttpError> {
        let limit = self.max_bytes;
        let too_large = HttpError::TooLarge {
            target: self.target.clone(),
            limit,
        };
        if self.inner.content_length().is_some_and(|size| size > limit) {
            return Err(too_large);
        }
        let mut stream = std::pin::pin!(self.stream());
        let mut body = BytesMut::new();
        while let Some(chunk) = stream.try_next().await? {
            if (body.len() + chunk.len()) as u64 > limit {
                return Err(too_large);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body.freeze())
    }

    /// Read the body as text, up to `max_response_bytes`. Invalid UTF-8 is replaced.
    pub async fn text(self) -> Result<String, HttpError> {
        Ok(String::from_utf8_lossy(&self.bytes().await?).into_owned())
    }

    /// Read the body as JSON, up to `max_response_bytes`.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T, HttpError> {
        let target = self.target.clone();
        let body = self.bytes().await?;
        serde_json::from_slice(&body).map_err(|error| HttpError::Decode {
            target,
            // The error's own text can quote the response.
            message: format!(
                "JSON {:?} error at line {} column {}",
                error.classify(),
                error.line(),
                error.column()
            ),
        })
    }

    /// Read the body piece by piece, whatever its size. Use it with
    /// [`send_streaming`](crate::clients::http::Request::send_streaming), or the whole body must
    /// arrive within the call's time limit.
    pub fn stream(self) -> impl Stream<Item = Result<Bytes, HttpError>> + Send + use<> {
        let Self {
            inner,
            target,
            read_timeout,
            ..
        } = self;
        futures::stream::try_unfold((inner, target), move |(mut inner, target)| async move {
            match timeout(read_timeout, inner.chunk()).await {
                Ok(Ok(Some(chunk))) => Ok(Some((chunk, (inner, target)))),
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(HttpError::transport(&target, error)),
                Err(_) => Err(HttpError::Timeout { target }),
            }
        })
    }

    /// The underlying response. Its body has no size limit.
    pub fn into_inner(self) -> reqwest::Response {
        self.inner
    }
}
