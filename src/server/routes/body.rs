//! The body of a request or an answer: nothing, some bytes, or a stream.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::{Stream, StreamExt, TryStreamExt};
use http_body::{Frame, SizeHint};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Empty, Full, StreamBody};
use sync_wrapper::SyncWrapper;

/// Any error, as other libraries hand it over.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// A request, as every route and layer sees it.
pub type Request = http::Request<Body>;

/// An answer.
pub type Response = http::Response<Body>;

/// The body of a request or an answer: nothing, some bytes, or a stream.
///
/// As an argument of a handler it is the whole body, as it arrives and without a limit.
///
/// ```
/// use dayzero::Body;
///
/// let short = Body::from("hello");
/// let nothing = Body::default();
/// # let _ = (short, nothing);
/// ```
pub struct Body {
    inner: SyncWrapper<UnsyncBoxBody<Bytes, BodyError>>,
    hint: SizeHint,
    ended: bool,
}

/// Why a body broke off.
#[derive(Debug)]
pub struct BodyError(BoxError);

impl Body {
    /// Take over the body of another library.
    pub fn new<B>(body: B) -> Self
    where
        B: http_body::Body<Data = Bytes> + Send + 'static,
        B::Error: Into<BoxError>,
    {
        let (hint, ended) = (body.size_hint(), body.is_end_stream());
        let inner = body.map_err(|error| BodyError(error.into())).boxed_unsync();
        Self {
            inner: SyncWrapper::new(inner),
            hint,
            ended,
        }
    }

    /// Send chunks as they come. An error breaks the answer off, so that the client notices.
    pub fn from_stream<E: Into<BoxError> + 'static>(
        stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    ) -> Self {
        Self::new(StreamBody::new(
            stream.map_ok(Frame::data).map_err(Into::into),
        ))
    }

    /// The chunks as they arrive. Trailers are dropped.
    pub fn into_stream(self) -> impl Stream<Item = Result<Bytes, BoxError>> + Send {
        let chunks = self.inner.into_inner().into_data_stream();
        chunks.map(|chunk| chunk.map_err(|error| error.0))
    }
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for BodyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.0)
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Body")
            .field("length", &self.hint.exact())
            .finish_non_exhaustive()
    }
}

impl Default for Body {
    fn default() -> Self {
        Self::new(Empty::new())
    }
}

impl<T: Into<Bytes>> From<T> for Body {
    fn from(bytes: T) -> Self {
        Self::new(Full::new(bytes.into()))
    }
}

impl http_body::Body for Body {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyError>>> {
        let inner = self.inner.get_mut();
        let frame = Pin::new(&mut *inner).poll_frame(cx);
        (self.hint, self.ended) = (inner.size_hint(), inner.is_end_stream());
        frame
    }

    fn size_hint(&self) -> SizeHint {
        self.hint
    }

    fn is_end_stream(&self) -> bool {
        self.ended
    }
}
