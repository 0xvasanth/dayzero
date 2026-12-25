//! The body of a request, which a client can send to its end even if nobody reads it.

use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, header};
use http_body::{Body, Frame, SizeHint};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use tokio::runtime::Handle;
use tokio::time::timeout;

/// How long a client may go on sending what nobody reads. Actix gives it about the same.
const GIVE_UP: Duration = Duration::from_secs(1);

/// The body as it arrives. When a handler drops it early, such as for a 413, the rest is read and
/// thrown away for a moment. Otherwise the connection is reset under a client that writes
/// everything before it reads, and the answer is lost.
pub(super) struct RequestBody {
    /// `None` once it has ended.
    incoming: Option<Incoming>,
    /// Whether the client sends nothing until somebody reads.
    on_request: bool,
}

impl RequestBody {
    pub fn of(request: Request<Incoming>) -> Request<Self> {
        let on_request = request.headers().contains_key(header::EXPECT);
        request.map(|incoming| Self {
            incoming: Some(incoming),
            on_request,
        })
    }
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        self.on_request = false;
        let Some(incoming) = &mut self.incoming else {
            return Poll::Ready(None);
        };
        let frame = ready!(Pin::new(incoming).poll_frame(cx));
        if !matches!(frame, Some(Ok(_))) {
            self.incoming = None;
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.incoming.as_ref().is_none_or(Body::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        let incoming = self.incoming.as_ref();
        incoming.map_or(SizeHint::with_exact(0), Body::size_hint)
    }
}

impl Drop for RequestBody {
    fn drop(&mut self) {
        if self.on_request || self.is_end_stream() {
            return;
        }
        // A thread that the app has started itself has no runtime. Then the client is cut off.
        if let (Some(rest), Ok(runtime)) = (self.incoming.take(), Handle::try_current()) {
            runtime.spawn(async { timeout(GIVE_UP, throw_away(rest)).await });
        }
    }
}

async fn throw_away(mut rest: Incoming) {
    while let Some(Ok(_)) = rest.frame().await {}
}
