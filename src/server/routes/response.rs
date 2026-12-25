//! What a handler returns, and how it becomes an answer.

use bytes::Bytes;
use http::{HeaderValue, StatusCode, header};

use crate::server::routes::answers::{is_unusable, unusable};
use crate::server::routes::{Body, Response};

/// Something a handler can return.
///
/// Text, bytes, `Json`, a [`Redirect`](crate::server::routes::Redirect), live events
/// ([`Sse`](crate::server::routes::Sse)), a large [`Download`](crate::server::routes::Download),
/// a status, or a whole [`Response`]. A status and headers can stand in front of any of them,
/// and all of them can be in a `Result`.
///
/// ```
/// use dayzero::{IntoResponse, Json, Result, StatusCode};
///
/// async fn create() -> Result<impl IntoResponse> {
///     let place = [("location", "/notes/7")];
///     Ok((StatusCode::CREATED, place, Json(7)))
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be the answer of a route",
    label = "a handler of a route cannot return this",
    note = "return `Json(value)`, text, a `StatusCode`, or a `Result` of one of them",
    note = "for `Json(value)`, the type of `value` needs `#[derive(serde::Serialize)]`"
)]
pub trait IntoResponse {
    /// Turn it into the answer.
    fn into_response(self) -> Response;
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

impl IntoResponse for () {
    fn into_response(self) -> Response {
        Response::default()
    }
}

impl IntoResponse for &'static str {
    fn into_response(self) -> Response {
        typed(self.into(), "text/plain; charset=utf-8")
    }
}

impl IntoResponse for String {
    fn into_response(self) -> Response {
        typed(self.into(), "text/plain; charset=utf-8")
    }
}

/// Without a content type that says more. Add one with `([("content-type", ...)], bytes)`.
impl IntoResponse for Bytes {
    fn into_response(self) -> Response {
        typed(self.into(), "application/octet-stream")
    }
}

impl IntoResponse for Vec<u8> {
    fn into_response(self) -> Response {
        Bytes::from(self).into_response()
    }
}

/// Without a content type.
impl IntoResponse for Body {
    fn into_response(self) -> Response {
        Response::new(self)
    }
}

/// Nothing but the status.
impl IntoResponse for StatusCode {
    fn into_response(self) -> Response {
        (self, ()).into_response()
    }
}

impl<T: IntoResponse> IntoResponse for (StatusCode, T) {
    fn into_response(self) -> Response {
        let mut response = self.1.into_response();
        if !is_unusable(&response) {
            *response.status_mut() = self.0;
        }
        response
    }
}

impl<T: IntoResponse, E: Into<crate::Error>> IntoResponse for Result<T, E> {
    fn into_response(self) -> Response {
        match self {
            Ok(value) => value.into_response(),
            Err(error) => error.into().into_response(),
        }
    }
}

/// `value` as a JSON answer. A value that cannot be written is a mistake in the code.
pub(crate) fn json(value: &impl serde::Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(text) => typed(text.into(), "application/json"),
        Err(error) => unusable(error),
    }
}

fn typed(body: Body, kind: &'static str) -> Response {
    let mut response = Response::new(body);
    let kind = HeaderValue::from_static(kind);
    response.headers_mut().insert(header::CONTENT_TYPE, kind);
    response
}
