//! From an answer of dayzero to one of Actix.

use std::pin::Pin;
use std::task::{Context, Poll, ready};

use actix_web::body::{BodySize, BoxBody, MessageBody};
use actix_web::http::header::{HeaderMap, HeaderName, HeaderValue};
use actix_web::http::{ConnectionType, Method, StatusCode, Version};
use actix_web::{HttpRequest, HttpResponse};
use bytes::Bytes;
use futures::FutureExt;
use http::header::CONTENT_LENGTH;
use http_body::{Body as _, Frame};
use http_body_util::BodyExt;

use crate::server::adapters::actix::home::{Home, Inside};
use crate::server::routes::{Body, BodyError, Response};

/// What an answer depends on in its request.
#[derive(Clone, Copy)]
pub(super) struct Asked {
    is_head: bool,
    /// HTTP/1.0 or older.
    is_old: bool,
}

impl Asked {
    pub fn by(request: &HttpRequest) -> Self {
        Self {
            is_head: request.method() == Method::HEAD,
            is_old: request.version() < Version::HTTP_11,
        }
    }
}

/// An answer whose body has begun, if its first part was there at once. Most have only one, and
/// then the main runtime is not needed any more.
pub(super) struct Begun {
    asked: Asked,
    head: http::response::Parts,
    length: Option<u64>,
    first: Option<Result<Frame<Bytes>, BodyError>>,
    rest: Option<Body>,
}

impl Begun {
    pub fn new(response: Response, asked: Asked) -> Self {
        let (head, mut body) = response.into_parts();
        // These statuses have no body. Actix leaves out its length and would still send it, and
        // the client would read it as the start of the next answer.
        let no_body = [http::StatusCode::NO_CONTENT, http::StatusCode::NOT_MODIFIED];
        if head.status.is_informational() || no_body.contains(&head.status) {
            return Self {
                asked,
                head,
                length: Some(0),
                first: None,
                rest: None,
            };
        }
        let length = head.headers.get(CONTENT_LENGTH);
        let length = length.and_then(|length| length.to_str().ok()?.parse().ok());
        // Without a body, the answer to a HEAD says nothing about the one to a GET.
        let says = |length: &u64| !asked.is_head || *length > 0;
        let length = length.or_else(|| body.size_hint().exact().filter(says));
        let (first, is_done) = match body.frame().now_or_never() {
            Some(None) => (None, true),
            Some(first) => (first, body.is_end_stream()),
            None => (None, false),
        };
        Self {
            asked,
            head,
            length,
            first,
            rest: (!is_done).then_some(body),
        }
    }
}

/// The answer for Actix. The rest of its body is read inside the runtime `home`.
pub(super) fn answer(answer: Begun, home: &Home) -> HttpResponse<BoxBody> {
    let Begun {
        asked,
        head,
        length,
        first,
        rest,
    } = answer;
    let body = Outgoing {
        length,
        first,
        rest: rest.map(|body| Inside::new(body, home.clone())),
    };
    let mut answer = HttpResponse::new(status(head.status)).set_body(BoxBody::new(body));
    append(&head.headers, answer.headers_mut());
    if asked.is_old && length.is_none() {
        // Such a client has no chunks: without a length, the end of the connection is that of
        // the body. Actix sends chunks to it all the same.
        answer.head_mut().no_chunking(true);
        let close = ConnectionType::Close;
        answer.head_mut().set_connection_type(close);
    }
    answer
}

pub(super) fn status(status: http::StatusCode) -> StatusCode {
    // Both types allow the same numbers.
    StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// Both sides accept the same headers, so none is left out.
pub(super) fn append(from: &http::HeaderMap, to: &mut HeaderMap) {
    for (name, value) in from {
        let name = HeaderName::from_bytes(name.as_ref());
        let value = HeaderValue::from_bytes(value.as_bytes());
        if let (Ok(name), Ok(value)) = (name, value) {
            to.append(name, value);
        }
    }
}

struct Outgoing {
    length: Option<u64>,
    first: Option<Result<Frame<Bytes>, BodyError>>,
    rest: Option<Inside<Body>>,
}

impl MessageBody for Outgoing {
    type Error = BodyError;

    fn size(&self) -> BodySize {
        self.length.map_or(BodySize::Stream, BodySize::Sized)
    }

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, BodyError>>> {
        let this = self.get_mut();
        loop {
            let frame = match (this.first.take(), &mut this.rest) {
                (Some(first), _) => Some(first),
                (None, Some(rest)) => {
                    let is_done = |frame: &Poll<Option<_>>| matches!(frame, Poll::Ready(None));
                    let frame = rest.poll(|body| body.poll_frame(cx), is_done);
                    ready!(frame.unwrap_or(Poll::Ready(None)))
                }
                (None, None) => None,
            };
            return Poll::Ready(match frame {
                Some(Ok(frame)) => match frame.into_data() {
                    // Actix would take it for the end of the body.
                    Ok(data) if data.is_empty() => continue,
                    Ok(data) => Some(Ok(data)),
                    // Trailers, which Actix cannot send.
                    Err(_) => continue,
                },
                Some(Err(error)) => Some(Err(error)),
                None => None,
            });
        }
    }
}
