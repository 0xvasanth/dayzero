//! From a request of Actix to one of dayzero.

use std::pin::Pin;
use std::task::{Context, Poll, ready};

use actix_web::dev::Payload;
use actix_web::http::Version;
use actix_web::http::header::HeaderMap;
use actix_web::rt;
use actix_web::{HttpMessage, HttpRequest};
use bytes::{Bytes, BytesMut};
use futures::{FutureExt, StreamExt, stream};
use http_body::{Frame, SizeHint};
use tokio::sync::mpsc;

use crate::error::ErrorCode;
use crate::server::routes::{Body, BoxError, Peer};
use crate::{Error, Result};

/// What the layers of the app left on a request that they handed to the native routes. When none of
/// those has its method, it goes on to a route of dayzero, which needs it.
pub(super) struct AfterLayers(pub http::Extensions);

/// The request without its body. Actix still uses the older types of the `http` crate.
pub(super) fn head(request: &HttpRequest) -> Result<http::Request<()>> {
    let mut head = http::Request::new(());
    let method = request.method().as_str().as_bytes();
    *head.method_mut() = http::Method::from_bytes(method).map_err(unreadable)?;
    *head.uri_mut() = request.uri().to_string().parse().map_err(unreadable)?;
    if request.version() == Version::HTTP_10 {
        *head.version_mut() = http::Version::HTTP_10;
    }
    *head.headers_mut() = headers(request.headers());
    if let Some(AfterLayers(extensions)) = request.extensions_mut().remove() {
        *head.extensions_mut() = extensions;
    } else if let Some(peer) = request.peer_addr() {
        head.extensions_mut().insert(Peer(peer));
    }
    Ok(head)
}

/// Both sides accept the same headers, so none is left out.
pub(super) fn headers(from: &HeaderMap) -> http::HeaderMap {
    let mut headers = http::HeaderMap::with_capacity(from.len());
    for (name, value) in from {
        let name = http::HeaderName::from_bytes(name.as_ref());
        let value = http::HeaderValue::from_bytes(value.as_bytes());
        if let (Ok(name), Ok(value)) = (name, value) {
            headers.append(name, value);
        }
    }
    headers
}

fn unreadable(_: impl std::error::Error) -> Error {
    Error::new(ErrorCode::InvalidFormat, "The request could not be read")
}

/// The length the client gave for the body. `None` when it did not say.
pub(super) fn length(request: &HttpRequest) -> Option<usize> {
    let headers = request.headers();
    match headers.get("content-length") {
        Some(length) => length.to_str().ok()?.parse().ok(),
        None => (!headers.contains_key("transfer-encoding")).then_some(0),
    }
}

/// What has arrived with the head is taken here, which is cheap and mostly everything. The layers
/// do not wait for the rest: a client can send it as slowly as it likes.
pub(super) async fn body(request: &HttpRequest, mut payload: Payload) -> Body {
    if length(request) == Some(0) {
        return Body::default();
    }
    // Actix hands over the start of the body right after it has asked for an answer.
    tokio::task::yield_now().await;
    let mut start = BytesMut::new();
    loop {
        match payload.next().now_or_never() {
            Some(Some(Ok(chunk))) => start.extend_from_slice(&chunk),
            Some(Some(Err(error))) => {
                let error = Err::<Bytes, _>(error.to_string());
                return Body::from_stream(stream::iter([error]));
            }
            Some(None) => return start.freeze().into(),
            None => {
                let length = length(request).map(|length| length as u64);
                return streamed(start.freeze(), payload, length);
            }
        }
    }
}

/// Actix's payload stays on its thread, and dayzero's bodies may move. A channel of one chunk
/// joins them, so that a slow handler slows the client down.
fn streamed(start: Bytes, mut payload: Payload, length: Option<u64>) -> Body {
    let (sender, receiver) = mpsc::channel::<Result<Bytes, BoxError>>(1);
    if !start.is_empty() {
        // The channel is new, so there is room for it.
        let _ = sender.try_send(Ok(start));
    }
    rt::spawn(async move {
        loop {
            let chunk = tokio::select! {
                chunk = payload.next() => chunk,
                () = sender.closed() => return,
            };
            let Some(chunk) = chunk else { return };
            let chunk = chunk.map_err(|error| error.to_string().into());
            if sender.send(chunk).await.is_err() {
                return;
            }
        }
    });
    Body::new(Channel {
        receiver,
        left: length,
    })
}

/// A body whose chunks come through a channel.
pub(super) struct Channel {
    pub receiver: mpsc::Receiver<Result<Bytes, BoxError>>,
    /// How many bytes are still to come, if that is known.
    pub left: Option<u64>,
}

impl http_body::Body for Channel {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let chunk = ready!(self.receiver.poll_recv(cx));
        if let (Some(Ok(chunk)), Some(left)) = (&chunk, &mut self.left) {
            *left = left.saturating_sub(chunk.len() as u64);
        }
        Poll::Ready(chunk.map(|chunk| chunk.map(Frame::data)))
    }

    fn size_hint(&self) -> SizeHint {
        self.left
            .map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}
