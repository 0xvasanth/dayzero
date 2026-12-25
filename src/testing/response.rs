//! What the app answered in a test.

use std::fmt;

use bytes::Bytes;
use http::StatusCode;
use http::response::Parts;
use serde::de::DeserializeOwned;

/// The whole answer of the app.
///
/// What a test asks for and the answer does not have ends the test, and the message shows the
/// answer.
#[derive(Clone)]
pub struct TestResponse {
    head: Parts,
    body: Bytes,
    /// Why the body broke off, if it did.
    broken: Option<String>,
}

impl TestResponse {
    pub(super) fn new(head: Parts, body: Result<Bytes, String>) -> Self {
        let (body, broken) = match body {
            Ok(body) => (body, None),
            Err(error) => (Bytes::new(), Some(error)),
        };
        Self { head, body, broken }
    }

    /// The status, such as 200.
    pub fn status(&self) -> StatusCode {
        self.head.status
    }

    /// End the test unless this is the status.
    #[track_caller]
    pub fn expect_status(self, status: u16) -> Self {
        assert_eq!(self.head.status.as_u16(), status, "{self:?}");
        self
    }

    /// The value of a header, if it is there and is text. The first one if it was sent several
    /// times.
    pub fn header(&self, name: &str) -> Option<&str> {
        let value = self.head.headers.get(name);
        value.and_then(|value| value.to_str().ok())
    }

    /// The body as it came. Empty if it broke off, see [`broke_off`](Self::broke_off).
    pub fn bytes(&self) -> &Bytes {
        &self.body
    }

    /// The body as text.
    #[track_caller]
    pub fn text(&self) -> &str {
        match std::str::from_utf8(&self.body) {
            Ok(text) => text,
            Err(_) => panic!("the body is not text: {self:?}"),
        }
    }

    /// The body, read as JSON.
    #[track_caller]
    pub fn json<T: DeserializeOwned>(&self) -> T {
        match serde_json::from_slice(&self.body) {
            Ok(value) => value,
            Err(error) => panic!("the body does not fit: {error}\n{self:?}"),
        }
    }

    /// Whether a stream ended with an error instead of its last piece.
    pub fn broke_off(&self) -> bool {
        self.broken.is_some()
    }
}

impl fmt::Debug for TestResponse {
    /// The status and the text, which is what one wants to see when a test fails.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = String::from_utf8_lossy(&self.body);
        write!(f, "{} {text}", self.head.status)?;
        match &self.broken {
            Some(error) => write!(f, " (broke off: {error})"),
            None => Ok(()),
        }
    }
}
