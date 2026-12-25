//! Feeds the body to `multer`, one piece at a time.
//!
//! `multer` takes everything a stream has ready before it looks at any of it, and puts no
//! limit on the lines between two fields. A fast client could so fill the memory. Here it
//! gets a piece only when what it has is not enough, and fields have a limit.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use futures::Stream;
use futures::stream::BoxStream;

use crate::server::routes::{Body, BoxError};

/// The most that may arrive before the headers of a field are complete.
const FIELD_HEADERS: usize = 64 * 1024;

/// The most that `multer` gets at once. A chunk can be the whole form, and must not use up what
/// the headers at its start may have.
const PIECE: usize = 16 * 1024;

/// What the reader of the form tells the [`Source`].
pub(super) struct Flow {
    /// The next poll gives nothing, so that `multer` first uses what it has.
    pause: AtomicBool,
    /// Bytes that may still arrive for the step the form is in.
    left: AtomicUsize,
}

impl Flow {
    pub fn new() -> Self {
        Self {
            pause: AtomicBool::new(false),
            left: AtomicUsize::new(usize::MAX),
        }
    }

    /// The form looks for the next field, or goes on after a handler gave up waiting for it.
    pub fn next_field(&self) {
        // Not more than is left: each new try would otherwise allow for as much again.
        self.left.fetch_min(FIELD_HEADERS, Ordering::Relaxed);
        self.pause.store(true, Ordering::Relaxed);
    }

    /// The form reads the content of a field, which has limits of its own.
    pub fn content(&self) {
        self.left.store(usize::MAX, Ordering::Relaxed);
    }
}

/// The body of the request.
pub(super) struct Source {
    chunks: BoxStream<'static, Result<Bytes, BoxError>>,
    /// What is left of the last chunk.
    rest: Bytes,
    flow: Arc<Flow>,
}

impl Source {
    pub fn new(body: Body, flow: Arc<Flow>) -> Self {
        Self {
            chunks: Box::pin(body.into_stream()),
            rest: Bytes::new(),
            flow,
        }
    }
}

/// A field whose headers do not end.
#[derive(Debug, thiserror::Error)]
#[error("the headers of a field are larger than {FIELD_HEADERS} bytes")]
pub(super) struct HeadersTooLarge;

impl Stream for Source {
    type Item = Result<Bytes, BoxError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.flow.pause.swap(false, Ordering::Relaxed) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let left = self.flow.left.load(Ordering::Relaxed);
        if left == 0 {
            return Poll::Ready(Some(Err(HeadersTooLarge.into())));
        }
        if self.rest.is_empty() {
            match ready!(self.chunks.as_mut().poll_next(cx)) {
                Some(Ok(chunk)) => self.rest = chunk,
                end => return Poll::Ready(end),
            }
        }
        let size = self.rest.len().min(PIECE);
        let left = left.saturating_sub(size);
        self.flow.left.store(left, Ordering::Relaxed);
        self.flow.pause.store(true, Ordering::Relaxed);
        Poll::Ready(Some(Ok(self.rest.split_to(size))))
    }
}
