//! What the description of the API says about one answer of a handler.

use http::StatusCode;
use schemars::JsonSchema;
use serde_json::{Map, Value};

use crate::error::ErrorResponse;
use crate::server::routes::openapi::operation::{Make, make};

/// One answer of a handler: its status, its content type and its shape.
///
/// ```
/// use dayzero::StatusCode;
/// use dayzero::openapi::Answer;
///
/// let answer = Answer::json::<Vec<String>>(StatusCode::OK)
///     .description("The names, sorted")
///     .header("x-total", "How many there are")
///     .example("two", serde_json::json!(["Ada", "Bob"]));
/// ```
#[derive(Clone)]
pub struct Answer {
    pub(super) status: StatusCode,
    pub(super) description: Option<String>,
    pub(super) headers: Vec<(String, String)>,
    pub(super) content: Option<(&'static str, Option<Make>)>,
    pub(super) examples: Map<String, Value>,
}

impl Answer {
    /// Nothing but the status.
    pub fn empty(status: StatusCode) -> Self {
        Self {
            status,
            description: None,
            headers: Vec::new(),
            content: None,
            examples: Map::new(),
        }
    }

    /// A `T` in JSON.
    pub fn json<T: JsonSchema>(status: StatusCode) -> Self {
        Self::content(status, "application/json").shape::<T>()
    }

    /// Something else of this content type, such as `image/png`, or `*/*` for any.
    pub fn content(status: StatusCode, kind: &'static str) -> Self {
        Self {
            content: Some((kind, None)),
            ..Self::empty(status)
        }
    }

    /// The error that dayzero makes of an [`Error`](crate::Error), with this status.
    pub fn error(status: StatusCode) -> Self {
        Self::json::<ErrorResponse>(status)
    }

    /// An error of dayzero if `status` is one, and nothing but the status otherwise.
    #[doc(hidden)]
    pub fn with_status(status: StatusCode) -> Self {
        if status.is_client_error() || status.is_server_error() {
            return Self::error(status);
        }
        Self::empty(status)
    }

    /// The content has the shape of a `T`, for a content type that is not JSON.
    pub fn shape<T: JsonSchema>(mut self) -> Self {
        if let Some((_, shape)) = &mut self.content {
            *shape = Some(make::<T>);
        }
        self
    }

    /// When it is answered. Without this, it is the name of the status.
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// A header that comes with it, and what it says.
    pub fn header(mut self, name: impl Into<String>, text: impl Into<String>) -> Self {
        self.headers.push((name.into(), text.into()));
        self
    }

    /// An example of the content. Without content of its own, the answer adds it to the one with the
    /// same status.
    pub fn example(mut self, name: impl Into<String>, value: Value) -> Self {
        self.examples.insert(name.into(), value);
        self
    }
}

/// An answer whose type says what it looks like, for [`doc`](fn@super::doc).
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
