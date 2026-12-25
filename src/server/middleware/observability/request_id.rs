//! An id for every request.

use http::{HeaderMap, HeaderValue};
use uuid::Uuid;

use crate::context::{REQUEST_ID_HEADER, RequestId};
use crate::server::middleware::{Layer, Next};
use crate::server::routes::{Request, Response};

const MAX_LENGTH: usize = 128;

/// Give every request an id: in its extensions, on the answer, and as
/// [`RequestId::current`] while it is handled.
///
/// An incoming `x-request-id` is kept if it is 1 to 128 ASCII letters, digits, `-`, `_` or `.`.
/// Anything else is replaced by a new UUID, because the value ends up in logs.
pub(in crate::server::middleware) fn request_id() -> Layer {
    Layer::from_fn("request_id", run)
}

async fn run(mut request: Request, next: Next) -> Response {
    let id = incoming(request.headers()).unwrap_or_else(|| Uuid::new_v4().to_string());
    let header = HeaderValue::from_str(&id);
    let id = RequestId(id);
    request.extensions_mut().insert(id.clone());
    // `run` is called inside of the scope, because a layer may do its work right there.
    let mut response = id.scope(async move { next.run(request).await }).await;
    if let Ok(header) = header {
        response.headers_mut().insert(REQUEST_ID_HEADER, header);
    }
    response
}

fn incoming(headers: &HeaderMap) -> Option<String> {
    let id = headers.get(REQUEST_ID_HEADER)?.to_str().ok()?;
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    let valid = (1..=MAX_LENGTH).contains(&id.len()) && id.bytes().all(allowed);
    valid.then(|| id.to_owned())
}
