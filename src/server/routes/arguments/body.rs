//! The body of a request, as bytes, as text or as it arrives.

use std::mem;

use bytes::Bytes;
use http::{HeaderMap, header};
use http_body_util::{BodyExt, LengthLimitError, Limited};

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::{Argument, Body, Needs, Request};
use crate::{Error, Result};

/// What an argument reads at most when nothing else is set.
const DEFAULT_LIMIT: usize = 2 << 20;

/// The most bytes that an argument reads from a body. A layer sets it.
#[derive(Debug, Clone, Copy)]
pub struct BodyLimit(pub usize);

/// The whole body at once, up to the limit.
impl Argument<Request> for Bytes {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        read(request).await
    }
}

/// The whole body as text, up to the limit. Text that is not UTF-8 is a 400.
impl Argument<Request> for String {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let text = String::from_utf8(read(request).await?.into());
        text.map_err(|_| Error::new(ErrorCode::InvalidFormat, "The body is not valid UTF-8"))
    }
}

/// The body as it arrives, without a limit.
impl Argument<Request> for Body {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        Ok(mem::take(request.body_mut()))
    }
}

/// The whole request. Other arguments can still read everything but its body.
impl Argument<Request> for Request {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let mut whole = Request::new(mem::take(request.body_mut()));
        *whole.method_mut() = request.method().clone();
        *whole.uri_mut() = request.uri().clone();
        *whole.version_mut() = request.version();
        *whole.headers_mut() = request.headers().clone();
        *whole.extensions_mut() = request.extensions().clone();
        Ok(whole)
    }
}

/// Read the body up to the limit that the layers around the route have set.
pub(super) async fn read(request: &mut Request) -> Result<Bytes> {
    let limit = limit(request);
    let length = request.headers().get(header::CONTENT_LENGTH);
    let length = length.and_then(|length| length.to_str().ok()?.parse::<usize>().ok());
    if length.is_some_and(|length| length > limit) {
        return Err(too_large("The body", limit));
    }
    let body = mem::take(request.body_mut());
    match Limited::new(body, limit).collect().await {
        Ok(body) => Ok(body.to_bytes()),
        Err(error) if error.is::<LengthLimitError>() => Err(too_large("The body", limit)),
        Err(error) => Err(broke_off(&*error)),
    }
}

/// The most bytes that an argument may keep in memory for this request.
pub(super) fn limit(request: &Request) -> usize {
    let limit = request.extensions().get::<BodyLimit>();
    limit.map_or(DEFAULT_LIMIT, |BodyLimit(bytes)| *bytes)
}

/// The content type in lower case, without what comes after the `;`. Empty if there is none.
pub(super) fn media_type(headers: &HeaderMap) -> String {
    let kind = headers.get(header::CONTENT_TYPE);
    let kind = kind.and_then(|kind| kind.to_str().ok()?.split(';').next());
    kind.unwrap_or_default().trim().to_ascii_lowercase()
}

/// The client left, or sent something that is not HTTP.
pub(super) fn broke_off(error: &(dyn std::error::Error + 'static)) -> Error {
    tracing::debug!(error, "a request body broke off");
    let text = "The body of the request could not be read";
    Error::new(ErrorCode::InvalidFormat, text)
}

pub(super) fn too_large(what: &str, limit: usize) -> Error {
    let text = format!("{what} is larger than {limit} bytes");
    Error::new(ErrorCode::PayloadTooLarge, text)
}

pub(super) fn unexpected_type(expected: &str) -> Error {
    let text = format!("Expected a request with `Content-Type: {expected}`");
    Error::new(ErrorCode::UnsupportedMediaType, text)
}
