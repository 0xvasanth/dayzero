//! A request to an app that runs inside a test.

use std::net::{Ipv4Addr, SocketAddr};

use bytes::Bytes;
use futures::future::BoxFuture;
use http::{HeaderName, HeaderValue, Method, header};
use http_body_util::BodyExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;

use crate::server::routes::{Body, Peer, Request, Service};
use crate::testing::TestResponse;

const BOUNDARY: &str = "----dayzero-test";

/// A request that is sent by `.await`, through every layer of the app.
///
/// A value that no client could send, such as a header with a line break, ends the test.
#[must_use = "it is sent by `.await`"]
pub struct TestRequest {
    service: Service,
    request: Request,
    body: Bytes,
    /// The fields of a form with files, without the end.
    parts: Vec<u8>,
}

impl TestRequest {
    #[track_caller]
    pub(super) fn new(service: Service, method: Method, path: &str) -> Self {
        let mut request = Request::new(Body::default());
        *request.method_mut() = method;
        *request.uri_mut() = match path.parse() {
            Ok(address) => address,
            Err(error) => panic!("`{path}` is not an address: {error}"),
        };
        let host = HeaderValue::from_static("localhost");
        request.headers_mut().insert(header::HOST, host);
        let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 50_000));
        request.extensions_mut().insert(Peer(peer));
        Self {
            service,
            request,
            body: Bytes::new(),
            parts: Vec::new(),
        }
    }

    /// Add a header.
    #[track_caller]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        let name = HeaderName::from_bytes(name.as_bytes());
        let (Ok(name), Ok(value)) = (name, HeaderValue::from_str(value)) else {
            panic!("this name or value cannot be in a header");
        };
        self.request.headers_mut().append(name, value);
        self
    }

    /// Send this token, as `Authorization: Bearer ...`.
    #[track_caller]
    pub fn bearer(self, token: &str) -> Self {
        self.header("authorization", &format!("Bearer {token}"))
    }

    /// Send `value` as JSON.
    #[track_caller]
    pub fn json(self, value: &impl Serialize) -> Self {
        let text = match serde_json::to_vec(value) {
            Ok(text) => text,
            Err(error) => panic!("this cannot be written as JSON: {error}"),
        };
        self.typed("application/json", text.into())
    }

    /// Send the fields of a form without files.
    pub fn form(self, fields: &[(&str, &str)]) -> Self {
        let encode = |text| utf8_percent_encode(text, NON_ALPHANUMERIC);
        let fields = fields.iter();
        let fields = fields.map(|(name, value)| format!("{}={}", encode(name), encode(value)));
        let text = fields.collect::<Vec<_>>().join("&");
        self.typed("application/x-www-form-urlencoded", text.into())
    }

    /// Send a file as the field `field` of a form. Call it once for each file.
    pub fn file(
        mut self,
        field: &str,
        file_name: &str,
        content_type: &str,
        content: impl Into<Bytes>,
    ) -> Self {
        let head = format!(
            "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"{field}\"; \
             filename=\"{file_name}\"\r\ncontent-type: {content_type}\r\n\r\n"
        );
        self.parts.extend(head.as_bytes());
        self.parts.extend(content.into());
        self.parts.extend(b"\r\n");
        self
    }

    /// Send these bytes. Add a `content-type` with [`header`](Self::header) if it matters.
    pub fn body(mut self, content: impl Into<Bytes>) -> Self {
        self.body = content.into();
        self
    }

    fn typed(mut self, content_type: &'static str, content: Bytes) -> Self {
        let content_type = HeaderValue::from_static(content_type);
        let headers = self.request.headers_mut();
        headers.insert(header::CONTENT_TYPE, content_type);
        self.body(content)
    }

    async fn send(mut self) -> TestResponse {
        if !self.parts.is_empty() {
            self.parts.extend(format!("--{BOUNDARY}--\r\n").as_bytes());
            let content = std::mem::take(&mut self.parts);
            self = self.typed(
                "multipart/form-data; boundary=----dayzero-test",
                content.into(),
            );
        }
        let length = HeaderValue::from(self.body.len());
        if !self.body.is_empty() {
            let headers = self.request.headers_mut();
            headers.insert(header::CONTENT_LENGTH, length);
        }
        *self.request.body_mut() = Body::from(self.body);
        let (head, body) = self.service.handle(self.request).await.into_parts();
        let body = body.collect().await.map(|body| body.to_bytes());
        TestResponse::new(head, body.map_err(|error| error.to_string()))
    }
}

impl IntoFuture for TestRequest {
    type Output = TestResponse;
    type IntoFuture = BoxFuture<'static, TestResponse>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}
