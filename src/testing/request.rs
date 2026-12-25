//! A request to an app that runs inside a test.

use std::net::{Ipv4Addr, SocketAddr};

use bytes::Bytes;
use futures::future::BoxFuture;
use http::{HeaderMap, HeaderName, HeaderValue, Method, header};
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
    /// Its headers are those that the test gave with `header`.
    request: Request,
    /// What is sent unless the test gave a header of the same name.
    defaults: HeaderMap,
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
        let defaults = HeaderMap::from_iter([(header::HOST, host)]);
        let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 50_000));
        request.extensions_mut().insert(Peer(peer));
        Self {
            service,
            request,
            defaults,
            body: Bytes::new(),
            parts: Vec::new(),
        }
    }

    /// Send this header. It takes the place of what the request would say by itself, such as its
    /// `host` or the `content-type` of [`json`](Self::json), and the same name again sends another
    /// value.
    #[track_caller]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        let (name, value) = checked(name, value);
        self.request.headers_mut().append(name, value);
        self
    }

    /// Send this token, as `Authorization: Bearer ...`.
    #[track_caller]
    pub fn bearer(mut self, token: &str) -> Self {
        let (name, value) = checked("authorization", &format!("Bearer {token}"));
        self.defaults.insert(name, value);
        self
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
        self.defaults.insert(header::CONTENT_TYPE, content_type);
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
            self.defaults.insert(header::CONTENT_LENGTH, length);
        }
        // What the test gave replaces every default of the same name, and keeps all its values.
        let given = std::mem::take(self.request.headers_mut());
        self.defaults.extend(given);
        *self.request.headers_mut() = self.defaults;
        *self.request.body_mut() = Body::from(self.body);
        let (head, body) = self.service.handle(self.request).await.into_parts();
        let body = body.collect().await.map(|body| body.to_bytes());
        TestResponse::new(head, body.map_err(|error| error.to_string()))
    }
}

#[track_caller]
fn checked(name: &str, value: &str) -> (HeaderName, HeaderValue) {
    let name = HeaderName::from_bytes(name.as_bytes());
    let (Ok(name), Ok(value)) = (name, HeaderValue::from_str(value)) else {
        panic!("this name or value cannot be in a header");
    };
    (name, value)
}

impl IntoFuture for TestRequest {
    type Output = TestResponse;
    type IntoFuture = BoxFuture<'static, TestResponse>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::Clients;
    use crate::server::routes::{Access, Routes};

    /// Send it to a handler that answers with every value of these headers, as they arrive.
    async fn arrives(change: impl FnOnce(TestRequest) -> TestRequest) -> Vec<String> {
        async fn show(request: Request) -> String {
            let shown = [
                "host",
                "authorization",
                "content-type",
                "content-length",
                "cookie",
            ];
            let headers = shown.iter().flat_map(|name| {
                let values = request.headers().get_all(*name).iter();
                values.map(move |value| format!("{name}: {}\n", value.to_str().unwrap()))
            });
            headers.collect()
        }
        let routes = Routes::new("/show").post("/", show, Access::Public);
        let service = routes.connect(&Clients::default()).unwrap();
        let answer = change(TestRequest::new(service, Method::POST, "/show")).await;
        let answer = answer.expect_status(200);
        answer.text().lines().map(str::to_owned).collect()
    }

    #[tokio::test]
    async fn a_header_of_the_test_takes_the_place_of_what_the_request_says_itself() {
        const PATCH: &str = "application/merge-patch+json";

        assert_eq!(arrives(|request| request).await, ["host: localhost"]);
        let host = arrives(|request| request.header("host", "notes.example")).await;
        assert_eq!(host, ["host: notes.example"]);

        // Before or after the body, and also if the body comes with a type of its own.
        let expected = [
            "host: localhost",
            &format!("content-type: {PATCH}"),
            "content-length: 1",
        ];
        let after = arrives(|request| request.json(&1).header("Content-Type", PATCH)).await;
        assert_eq!(after, expected);
        let before = arrives(|request| request.header("content-type", PATCH).json(&1)).await;
        assert_eq!(before, expected);
        let form = |request: TestRequest| request.header("content-type", PATCH).form(&[("a", "b")]);
        assert_eq!(arrives(form).await[1], expected[1]);
        let file = |request: TestRequest| {
            let request = request.header("content-type", PATCH);
            request.file("a", "a.txt", "text/plain", "b")
        };
        assert_eq!(arrives(file).await[1], expected[1]);

        let length = |request: TestRequest| request.body("a").header("content-length", "9");
        assert_eq!(
            arrives(length).await,
            ["host: localhost", "content-length: 9"]
        );
        let token = |request: TestRequest| {
            let request = request.bearer("ann").bearer("bob");
            request.header("authorization", "Basic eDp5")
        };
        let expected = ["host: localhost", "authorization: Basic eDp5"];
        assert_eq!(arrives(token).await, expected);
    }

    #[tokio::test]
    async fn a_header_given_again_is_sent_again() {
        let twice = |request: TestRequest| {
            let request = request.header("cookie", "a=1").header("cookie", "b=2");
            request.header("host", "one").header("Host", "two")
        };
        let expected = ["host: one", "host: two", "cookie: a=1", "cookie: b=2"];
        assert_eq!(arrives(twice).await, expected);
    }

    /// What has one value only is set, not added.
    #[tokio::test]
    async fn the_last_body_and_the_last_token_count() {
        let changed = |request: TestRequest| {
            let request = request.bearer("ann").json(&"longer");
            request.bearer("bob").form(&[("a", "b")])
        };
        let expected = [
            "host: localhost",
            "authorization: Bearer bob",
            "content-type: application/x-www-form-urlencoded",
            "content-length: 3",
        ];
        assert_eq!(arrives(changed).await, expected);
    }
}
