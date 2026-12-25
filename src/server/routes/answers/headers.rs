//! Headers together with an answer.

use std::fmt::Display;

use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};

use crate::server::routes::answers::{is_unusable, unusable};
use crate::server::routes::{IntoResponse, Response};

/// The answer with these headers. They replace those that the answer has itself, except
/// cookies, which are added.
impl<T: IntoResponse> IntoResponse for (HeaderMap, T) {
    fn into_response(self) -> Response {
        let (new, answer) = self;
        let mut response = answer.into_response();
        if is_unusable(&response) {
            return response;
        }
        let headers = response.headers_mut();
        for name in new.keys().filter(|name| *name != header::SET_COOKIE) {
            headers.remove(name);
        }
        for (name, value) in &new {
            headers.append(name, value.clone());
        }
        response
    }
}

/// The answer with a few headers, such as `([("cache-control", "no-store")], Json(note))`.
///
/// A name or a value that HTTP does not allow is a 500, and is logged.
impl<Name, Value, T, const N: usize> IntoResponse for ([(Name, Value); N], T)
where
    Name: TryInto<HeaderName, Error: Display>,
    Value: TryInto<HeaderValue, Error: Display>,
    T: IntoResponse,
{
    fn into_response(self) -> Response {
        let (new, answer) = self;
        let mut headers = HeaderMap::new();
        for (name, value) in new {
            let name = match name.try_into() {
                Ok(name) => name,
                Err(error) => return unusable(error),
            };
            match value.try_into() {
                Ok(value) => headers.append(name, value),
                Err(error) => return unusable(error),
            };
        }
        (headers, answer).into_response()
    }
}

/// A status, headers and an answer.
impl<Headers, T> IntoResponse for (StatusCode, Headers, T)
where
    (Headers, T): IntoResponse,
{
    fn into_response(self) -> Response {
        let (status, headers, answer) = self;
        (status, (headers, answer).into_response()).into_response()
    }
}
