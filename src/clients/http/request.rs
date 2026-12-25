//! Building a request.

use std::{sync::Arc, time::Duration};

use reqwest::{
    Method,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Serialize;

use crate::clients::http::client::{Authorize, limit};
use crate::clients::http::send::Call;
use crate::clients::http::{Http, HttpError, Response};
use crate::context::{REQUEST_ID_HEADER, RequestId};

const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");

/// A request being built. Problems, such as a malformed URL, are reported when it is sent.
#[must_use = "a request does nothing until it is sent"]
pub struct Request {
    client: Http,
    builder: reqwest::RequestBuilder,
    repeatable: bool,
    timeout: Duration,
    auth: Option<Arc<dyn Authorize>>,
}

impl Request {
    pub(super) fn new(client: Http, method: Method, url: &str) -> Self {
        Self {
            repeatable: method.is_idempotent(),
            timeout: Duration::from_secs(client.shared.config.timeout_secs),
            builder: client.shared.http.request(method, url),
            auth: None,
            client,
        }
    }

    /// Change anything the underlying builder offers and this one does not. A time limit
    /// set there is replaced by [`timeout`](Self::timeout).
    pub fn with(
        mut self,
        change: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    ) -> Self {
        self.builder = change(self.builder);
        self
    }

    /// Add a header.
    pub fn header(self, name: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        self.with(|builder| builder.header(name.as_ref(), value.as_ref()))
    }

    /// Add query parameters.
    pub fn query(self, query: &(impl Serialize + ?Sized)) -> Self {
        self.with(|builder| builder.query(query))
    }

    /// Send `Authorization: Bearer {token}`.
    pub fn bearer_auth(self, token: impl AsRef<str>) -> Self {
        self.with(|builder| builder.bearer_auth(token.as_ref()))
    }

    /// Send a user name and password as basic authentication.
    pub fn basic_auth(self, user: impl AsRef<str>, password: impl AsRef<str>) -> Self {
        self.with(|builder| builder.basic_auth(user.as_ref(), Some(password.as_ref())))
    }

    /// Send a JSON body.
    pub fn json(self, body: &(impl Serialize + ?Sized)) -> Self {
        self.with(|builder| builder.json(body))
    }

    /// Send a form body.
    pub fn form(self, body: &(impl Serialize + ?Sized)) -> Self {
        self.with(|builder| builder.form(body))
    }

    /// Send this body. One made from a stream cannot be sent twice, so it is not retried.
    pub fn body(self, body: impl Into<reqwest::Body>) -> Self {
        self.with(|builder| builder.body(body))
    }

    /// Change the time limit of this call.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Send an `Idempotency-Key`, by which the server recognises a repeat. This allows
    /// retries for any method, so use it only with servers that support it.
    pub fn idempotency_key(self, key: impl AsRef<str>) -> Self {
        self.header(IDEMPOTENCY_KEY, key).repeatable()
    }

    /// Allow retries for a request that is safe to repeat although its method, such as
    /// `POST`, does not say so.
    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// Send once, for callers that handle failures themselves.
    #[cfg(feature = "gcs")]
    pub(crate) fn no_retries(mut self) -> Self {
        self.repeatable = false;
        self
    }

    /// Get the bearer token from `auth` when the request is sent.
    #[cfg(feature = "gcp")]
    pub(crate) fn authorize(mut self, auth: Arc<dyn Authorize>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Send the request. Any status is a success here; see
    /// [`Response::error_for_status`]. The time limit also covers reading the response.
    pub async fn send(self) -> Result<Response, HttpError> {
        self.run(true).await
    }

    /// Send the request and stream the response, for bodies of any size. The time limit
    /// applies to getting the response, and then to each wait for more of the body.
    pub async fn send_streaming(self) -> Result<Response, HttpError> {
        self.run(false).await
    }

    async fn run(self, limit_body: bool) -> Result<Response, HttpError> {
        let mut request = self.builder.build().map_err(HttpError::build)?;
        add_request_id(request.headers_mut());
        Call {
            shared: &self.client.shared,
            auth: self.auth.as_deref(),
            timeout: limit(self.timeout),
            repeatable: self.repeatable,
            limit_body,
        }
        .run(request)
        .await
    }
}

fn add_request_id(headers: &mut HeaderMap) {
    if !headers.contains_key(REQUEST_ID_HEADER)
        && let Some(id) = RequestId::current()
        && let Ok(value) = HeaderValue::from_str(&id.0)
    {
        headers.insert(REQUEST_ID_HEADER, value);
    }
}
