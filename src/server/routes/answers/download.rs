//! A large answer that is sent while it is made.

use std::fmt;

use bytes::Bytes;
use futures::{Stream, TryStreamExt};
use http::{HeaderMap, HeaderValue, header};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::server::routes::answers::unusable;
use crate::server::routes::{Body, BoxError, IntoResponse, Response};

/// A large answer that is sent while it is made, such as the export of a whole table.
///
/// ```
/// use bytes::Bytes;
/// use dayzero::server::routes::Download;
/// use futures::{StreamExt, stream};
///
/// async fn export() -> Download {
///     // In an app, the rows come from the database, one after the other.
///     let rows = stream::iter(1..=3).map(|id| Ok::<_, std::io::Error>(Bytes::from(format!("{id}\n"))));
///     Download::new("text/csv", rows).file_name("notes.csv")
/// }
/// ```
///
/// Only the chunk that is being sent is in memory. When the stream fails, the answer breaks
/// off, so the client notices that it does not have everything, and the error is logged.
///
/// A client that stops reading keeps the stream, and what it holds such as a database connection,
/// until it leaves. Put a proxy with a send timeout in front, or read the rows in pages.
#[must_use = "return it from the handler"]
pub struct Download {
    content_type: String,
    file_name: Option<String>,
    body: Body,
}

impl Download {
    /// An answer of this content type, such as `text/csv`, with these chunks.
    pub fn new<E: Into<BoxError> + 'static>(
        content_type: impl Into<String>,
        chunks: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> Self {
        let chunks = chunks.map_err(|error| {
            let error = error.into();
            tracing::error!(
                error = &*error as &dyn std::error::Error,
                "an answer broke off"
            );
            error
        });
        Self {
            content_type: content_type.into(),
            file_name: None,
            body: Body::from_stream(chunks),
        }
    }

    /// Have the browser save it as a file with this name, instead of showing it.
    pub fn file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }
}

impl IntoResponse for Download {
    fn into_response(self) -> Response {
        let mut headers = HeaderMap::new();
        match HeaderValue::try_from(self.content_type) {
            Ok(kind) => headers.insert(header::CONTENT_TYPE, kind),
            Err(error) => return unusable(error),
        };
        if let Some(name) = self.file_name {
            match HeaderValue::try_from(attachment(&name)) {
                Ok(name) => headers.insert(header::CONTENT_DISPOSITION, name),
                Err(error) => return unusable(error),
            };
        }
        (headers, Response::new(self.body)).into_response()
    }
}

/// The name twice: plain for old programs, and percent-encoded, which can hold any letter.
fn attachment(name: &str) -> String {
    let plain = |c: char| match c {
        '"' | '\\' | '/' | '%' => '_',
        c if c == ' ' || c.is_ascii_graphic() => c,
        _ => '_',
    };
    let plain: String = name.chars().map(plain).collect();
    let encoded = utf8_percent_encode(name, NON_ALPHANUMERIC);
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

impl fmt::Debug for Download {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Download")
            .field("content_type", &self.content_type)
            .field("file_name", &self.file_name)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_cannot_break_out_of_its_header() {
        assert_eq!(
            attachment("notes 1.csv"),
            "attachment; filename=\"notes 1.csv\"; filename*=UTF-8''notes%201%2Ecsv"
        );
        assert_eq!(
            attachment("ä\"\r\nset-cookie: a"),
            "attachment; filename=\"____set-cookie: a\"; \
             filename*=UTF-8''%C3%A4%22%0D%0Aset%2Dcookie%3A%20a"
        );
    }
}
