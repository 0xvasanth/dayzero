//! What the answers of dayzero look like.

use bytes::Bytes;
use http::{HeaderMap, StatusCode};
use schemars::JsonSchema;

use crate::server::routes::openapi::{Answer, DescribeAnswer};
use crate::server::routes::{Created, Download, Json, Sse};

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
