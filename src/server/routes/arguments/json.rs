//! JSON in a request and in an answer.

use http::{HeaderMap, header};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Result;
use crate::clients::Clients;
use crate::error::unusable_json;
use crate::server::routes::arguments::body;
use crate::server::routes::{Argument, IntoResponse, Needs, Request, Response, response};

/// The body of the request, read as JSON. As an answer, `T` written as JSON.
///
/// Text that is not JSON is a 400, JSON that does not fit `T` is a 422, another content type
/// is a 415, and a body over the limit is a 413.
#[derive(Debug, Clone, Copy, Default)]
pub struct Json<T>(pub T);

impl<T: DeserializeOwned + Send> Argument<Request> for Json<T> {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        if !is_json(request.headers()) {
            return Err(body::unexpected_type("application/json"));
        }
        let text = body::read(request).await?;
        let value = serde_json::from_slice(&text).map_err(|error| unusable_json(&text, &error))?;
        Ok(Self(value))
    }
}

/// `None` when the request has no content type, which means that it has no body.
impl<T: DeserializeOwned + Send> Argument<Request> for Option<Json<T>> {
    fn needs(needs: &mut Needs) {
        needs.body::<Json<T>>();
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        match request.headers().contains_key(header::CONTENT_TYPE) {
            true => Json::take(request, clients).await.map(Some),
            false => Ok(None),
        }
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        response::json(&self.0)
    }
}

/// `application/json`, or a type built on it such as `application/problem+json`.
fn is_json(headers: &HeaderMap) -> bool {
    let kind = body::media_type(headers);
    kind == "application/json" || (kind.starts_with("application/") && kind.ends_with("+json"))
}
