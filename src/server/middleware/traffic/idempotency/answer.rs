//! Keeping an answer, and giving it again.

use bytes::BytesMut;
use futures::StreamExt;
use http::{HeaderName, HeaderValue, StatusCode, header};
use http_body::Body as _;

use crate::Error;
use crate::error::{ErrorCode, ErrorResponse};
use crate::server::middleware::traffic::StoreError;
use crate::server::middleware::traffic::idempotency::Kept;
use crate::server::routes::{Body, BoxError, Response};

const REPLAYED: HeaderName = HeaderName::from_static("idempotent-replayed");

/// Whether the same request can get another answer a moment later.
pub(super) fn may_pass(status: u16) -> bool {
    status >= 500 || [408, 425, 429].contains(&status)
}

/// Read the answer. Returns it with what to keep: `None` to let the client try again.
pub(super) async fn collect(
    response: Response,
    max_bytes: usize,
) -> Result<(Response, Option<Kept>), BoxError> {
    let status = response.status();
    // A 401 says that nobody was recognised: the client signs in again and repeats the request.
    if may_pass(status.as_u16()) || status == StatusCode::UNAUTHORIZED {
        return Ok((response, None));
    }
    let content_type = response.headers().get(header::CONTENT_TYPE);
    let endless =
        content_type.is_some_and(|value| value.as_bytes().starts_with(b"text/event-stream"));
    let too_large = response.body().size_hint().lower() > max_bytes as u64;
    if endless || too_large {
        return Ok((response, Some(not_kept())));
    }

    let (parts, body) = response.into_parts();
    let mut stream = Box::pin(body.into_stream());
    let mut start = BytesMut::new();
    while let Some(chunk) = stream.next().await {
        start.extend_from_slice(&chunk?);
        if start.len() > max_bytes {
            let start = futures::stream::iter([Ok(start.freeze())]);
            let body = Body::from_stream(start.chain(stream));
            return Ok((Response::from_parts(parts, body), Some(not_kept())));
        }
    }
    let body = start.freeze();
    // The server adds these for each response.
    let own = [header::CONNECTION, header::DATE, header::TRANSFER_ENCODING];
    let headers = parts.headers.iter().filter(|(name, _)| !own.contains(name));
    let stored = Kept {
        status: status.as_u16(),
        headers: headers
            .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
            .collect(),
        body: body.clone(),
    };
    Ok((Response::from_parts(parts, Body::from(body)), Some(stored)))
}

/// Takes the place of an answer that could not be kept, so that the work is not done twice.
fn not_kept() -> Kept {
    let code = ErrorCode::Custom("RESPONSE_NOT_KEPT".into());
    let message = "The request was already handled, but its response was not kept";
    let error = Error::new(code, message).with_status(409);
    Kept {
        status: 409,
        headers: vec![(
            header::CONTENT_TYPE.to_string(),
            b"application/json".to_vec(),
        )],
        body: serde_json::to_vec(&ErrorResponse::from(error))
            .unwrap_or_default()
            .into(),
    }
}

pub(super) fn replay(stored: Kept) -> Result<Response, StoreError> {
    let broken = |what| StoreError(format!("the kept answer has an invalid {what}"));
    let mut response = Response::new(stored.body.into());
    *response.status_mut() = StatusCode::from_u16(stored.status).map_err(|_| broken("status"))?;
    let headers = response.headers_mut();
    for (name, value) in stored.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| broken("header"))?;
        let value = HeaderValue::from_bytes(&value).map_err(|_| broken("header"))?;
        headers.append(name, value);
    }
    headers.insert(REPLAYED, HeaderValue::from_static("true"));
    Ok(response)
}
