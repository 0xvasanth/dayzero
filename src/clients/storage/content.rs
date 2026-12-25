//! What a file holds: bytes, text or a stream.

use std::any::Any;
use std::fmt::{self, Display};
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures::stream::{self, BoxStream};
use futures::{Stream, StreamExt, TryStreamExt};
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use crate::Error;
use crate::clients::storage::StorageError;
use crate::error::ErrorCode;

const BINARY: &str = "application/octet-stream";
/// Of a text in UTF-8.
pub(crate) const TEXT: &str = "text/plain; charset=utf-8";
/// How much of a file on this machine is read at once.
const READ_SIZE: usize = 256 * 1024;
/// The longest to wait for the next piece of what is to be stored.
const MAX_PAUSE: Duration = Duration::from_secs(30);
pub(super) const STALLED: &str = "it stopped arriving";

/// What a file holds: bytes, text, or a stream that is never in memory as a whole.
///
/// It is what [`Storage::put`](crate::storage::Storage::put) takes and what
/// [`Storage::read`](crate::storage::Storage::read) returns. Bytes and text convert into it.
///
/// ```
/// use dayzero::storage::Content;
///
/// let page = Content::from("<h1>Hello</h1>").with_type("text/html");
/// assert_eq!(page.length(), Some(14));
/// ```
pub struct Content {
    stream: BoxStream<'static, Result<Bytes, StorageError>>,
    length: Option<u64>,
    content_type: String,
    /// Whether it arrives with a request, so that its sender is at fault when it is not complete.
    pub(super) is_uploaded: bool,
}

impl Content {
    /// Content that arrives piece by piece. If the stream returns an error, nothing is stored.
    ///
    /// A [`dayzero::Error`](crate::Error) and a [`StorageError`] in the stream stay what they are.
    /// So a file of a form that is over its limit is a 413 also when the app counts or hashes its
    /// bytes on their way. Any other error is a 500, so turn one of another client of dayzero into a
    /// `dayzero::Error` first. A stream that pauses for longer than 30 seconds is a 500 as well.
    pub fn stream<E: Display + 'static>(
        stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> Self {
        Self::of(stream.map_err(stream_error))
    }

    /// The content of a file on this machine.
    pub async fn file(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let unreadable = |error: std::io::Error| StorageError::Content(error.to_string());
        let file = File::open(path).await.map_err(unreadable)?;
        let length = file.metadata().await.map_err(unreadable)?.len();
        Ok(Self::stream(pieces(file)).with_length(length))
    }

    /// Set the content type, such as `image/png`. Text starts as `text/plain`, and everything
    /// else as `application/octet-stream`.
    pub fn with_type(mut self, content_type: impl Into<String>) -> Self {
        self.content_type = content_type.into();
        self
    }

    /// Say how many bytes a stream has. A stream that turns out shorter or longer is an error,
    /// so an upload that broke off is not stored as if it were complete.
    pub fn with_length(mut self, length: u64) -> Self {
        self.length = Some(length);
        self
    }

    /// The content type.
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// The number of bytes, if it is known.
    pub fn length(&self) -> Option<u64> {
        self.length
    }

    /// Content that arrives with a request. Its errors are the answer to that request.
    pub(crate) fn uploaded(
        stream: impl Stream<Item = Result<Bytes, Error>> + Send + 'static,
    ) -> Self {
        Self {
            is_uploaded: true,
            ..Self::of(stream.map_err(StorageError::Request))
        }
    }

    /// Content whose errors are known.
    pub(super) fn of(
        stream: impl Stream<Item = Result<Bytes, StorageError>> + Send + 'static,
    ) -> Self {
        Self {
            stream: stream.boxed(),
            length: None,
            content_type: BINARY.into(),
            is_uploaded: false,
        }
    }

    /// The same content, which fails when it stalls or does not have the length it claims.
    pub(super) fn checked(self) -> Self {
        let (expected, is_uploaded) = (self.length, self.is_uploaded);
        let checked = stream::try_unfold((self.stream, 0), move |(mut stream, seen)| async move {
            let problem = |text| Err(incomplete(is_uploaded, text));
            let Ok(next) = timeout(MAX_PAUSE, stream.next()).await else {
                return problem(STALLED);
            };
            let Some(piece) = next.transpose()? else {
                return match expected {
                    Some(expected) if seen < expected => problem("it ended too early"),
                    _ => Ok(None),
                };
            };
            let seen = seen + piece.len() as u64;
            if expected.is_some_and(|expected| seen > expected) {
                return problem("it is longer than announced");
            }
            Ok(Some((piece, (stream, seen))))
        });
        Self {
            stream: checked.boxed(),
            ..self
        }
    }

    /// All of it in memory, or `None` if it is longer than `max_bytes`.
    pub(super) async fn collect(mut self, max_bytes: usize) -> Result<Option<Bytes>, StorageError> {
        let announced = self.length.unwrap_or_default();
        if announced > max_bytes as u64 {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(announced as usize);
        while let Some(piece) = self.stream.try_next().await? {
            if bytes.len() + piece.len() > max_bytes {
                return Ok(None);
            }
            bytes.extend_from_slice(&piece);
        }
        Ok(Some(bytes.into()))
    }
}

/// An error of dayzero stays what it is. Of any other, only the text is left.
fn stream_error(error: impl Display + 'static) -> StorageError {
    let text = error.to_string();
    let error: Box<dyn Any> = Box::new(error);
    match error.downcast::<StorageError>() {
        Ok(error) => *error,
        Err(error) => match error.downcast::<Error>() {
            Ok(error) => StorageError::Request(*error),
            Err(_) => StorageError::Content(text),
        },
    }
}

/// What it means that content does not arrive as a whole, or is longer than announced.
pub(super) fn incomplete(is_uploaded: bool, problem: &str) -> StorageError {
    if is_uploaded {
        // The same status and code as for a body that breaks off.
        let text = format!("The file could not be stored: {problem}");
        return StorageError::Request(Error::new(ErrorCode::InvalidFormat, text));
    }
    StorageError::Content(problem.into())
}

/// A file on this machine, piece by piece.
pub(super) fn pieces(file: File) -> impl Stream<Item = std::io::Result<Bytes>> + Send {
    stream::try_unfold(file, |mut file| async move {
        let mut piece = Vec::with_capacity(READ_SIZE);
        let limit = READ_SIZE as u64;
        let read = (&mut file).take(limit).read_to_end(&mut piece).await?;
        Ok((read > 0).then(|| (Bytes::from(piece), file)))
    })
}

impl From<Bytes> for Content {
    fn from(bytes: Bytes) -> Self {
        let length = bytes.len() as u64;
        Self::of(stream::iter([Ok(bytes)])).with_length(length)
    }
}

impl From<Vec<u8>> for Content {
    fn from(bytes: Vec<u8>) -> Self {
        Bytes::from(bytes).into()
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Self::from(text.into_bytes()).with_type(TEXT)
    }
}

impl From<&str> for Content {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Stream for Content {
    type Item = Result<Bytes, StorageError>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.stream.poll_next_unpin(context)
    }
}

impl fmt::Debug for Content {
    /// Leaves out the bytes, which may be private.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Content")
            .field("content_type", &self.content_type)
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abc() -> Content {
        Content::stream(stream::iter(
            ["a", "bc"].map(|piece| Ok::<_, String>(piece.into())),
        ))
    }

    async fn problem(content: Content) -> String {
        content
            .checked()
            .collect(100)
            .await
            .unwrap_err()
            .to_string()
    }

    #[tokio::test]
    async fn a_stream_must_have_the_length_it_claims() {
        for right in [abc(), abc().with_length(3)] {
            let bytes = right.checked().collect(3).await.unwrap();
            assert_eq!(bytes.unwrap(), "abc");
        }
        assert!(problem(abc().with_length(4)).await.contains("too early"));
        assert!(problem(abc().with_length(2)).await.contains("longer"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_that_stalls_ends_with_an_error() {
        let stalled = Content::stream(stream::pending::<Result<Bytes, String>>());
        assert!(problem(stalled).await.contains("stopped arriving"));
    }

    #[tokio::test]
    async fn collecting_stops_at_the_limit_whether_or_not_the_length_is_known() {
        assert!(abc().collect(2).await.unwrap().is_none());
        assert!(Content::from("abc").collect(2).await.unwrap().is_none());
        assert_eq!(
            Content::from("abc").collect(3).await.unwrap().unwrap(),
            "abc"
        );
    }
}
