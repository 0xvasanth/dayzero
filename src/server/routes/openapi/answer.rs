//! What the description of the API says about the answer of a handler.

use bytes::Bytes;
use http::{HeaderMap, StatusCode};
use schemars::JsonSchema;

use crate::server::routes::openapi::operation::{Make, make};
use crate::server::routes::{Created, Download, Json, Sse};

/// The answer of a handler that went well: its status, its content type and its shape.
#[derive(Clone)]
pub struct Answer {
    pub(super) status: StatusCode,
    pub(super) content: Option<(&'static str, Option<Make>)>,
}

impl Answer {
    /// Nothing but the status.
    pub fn empty(status: StatusCode) -> Self {
        let content = None;
        Self { status, content }
    }

    /// A `T` in JSON.
    pub fn json<T: JsonSchema>(status: StatusCode) -> Self {
        let content = Some(("application/json", Some(make::<T> as Make)));
        Self { status, content }
    }

    /// Something else of this content type, such as `image/png`, or `*/*` for any.
    pub fn content(status: StatusCode, kind: &'static str) -> Self {
        let content = Some((kind, None));
        Self { status, content }
    }
}

/// An answer whose type says what it looks like, for [`doc`](super::doc).
///
/// ```
/// use dayzero::openapi::{Answer, DescribeAnswer};
/// use dayzero::{IntoResponse, Response, StatusCode};
///
/// struct Picture(Vec<u8>);
///
/// impl IntoResponse for Picture {
///     fn into_response(self) -> Response {
///         ([("content-type", "image/png")], self.0).into_response()
///     }
/// }
///
/// impl DescribeAnswer for Picture {
///     fn describe() -> Answer {
///         Answer::content(StatusCode::OK, "image/png")
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`doc` cannot tell what `{Self}` looks like",
    label = "this answer does not describe itself",
    note = "for `Json(value)`, the type of `value` needs `#[derive(schemars::JsonSchema)]`",
    note = "`impl IntoResponse`, `StatusCode` and `Response` can be anything: name the type, such as `Created<Json<Note>>`",
    note = "a type of your own needs `impl DescribeAnswer`"
)]
pub trait DescribeAnswer {
    /// The status, the content type and the shape.
    fn describe() -> Answer;
}

impl<T: JsonSchema> DescribeAnswer for Json<T> {
    fn describe() -> Answer {
        Answer::json::<T>(StatusCode::OK)
    }
}

impl DescribeAnswer for () {
    fn describe() -> Answer {
        Answer::empty(StatusCode::OK)
    }
}

/// Answers that have a content type and no schema.
macro_rules! content {
    ($($answer:ty: $kind:literal,)*) => {$(
        impl DescribeAnswer for $answer {
            fn describe() -> Answer {
                Answer::content(StatusCode::OK, $kind)
            }
        }
    )*};
}

content! {
    &'static str: "text/plain",
    String: "text/plain",
    Bytes: "application/octet-stream",
    Vec<u8>: "application/octet-stream",
    Download: "*/*",
    Sse: "text/event-stream",
}

impl<T: DescribeAnswer> DescribeAnswer for Created<T> {
    fn describe() -> Answer {
        Answer {
            status: StatusCode::CREATED,
            ..T::describe()
        }
    }
}

impl<T: DescribeAnswer, E> DescribeAnswer for Result<T, E> {
    fn describe() -> Answer {
        T::describe()
    }
}

/// Without the headers, whose names the type does not say.
impl<T: DescribeAnswer> DescribeAnswer for (HeaderMap, T) {
    fn describe() -> Answer {
        T::describe()
    }
}

/// Without the headers, whose names the type does not say.
impl<Name, Value, T: DescribeAnswer, const N: usize> DescribeAnswer for ([(Name, Value); N], T) {
    fn describe() -> Answer {
        T::describe()
    }
}
