//! Helpers shared by the CSV and JSON tests.
#![allow(dead_code, unreachable_pub)]

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Yields `data` in pieces of `step` bytes, waiting before each, then ends or fails.
pub struct Pieces {
    data: Vec<u8>,
    position: usize,
    step: usize,
    fail_at_end: bool,
    ready: bool,
}

impl Pieces {
    pub fn new(data: impl AsRef<[u8]>, step: usize) -> Self {
        Self {
            data: data.as_ref().to_vec(),
            position: 0,
            step,
            fail_at_end: false,
            ready: false,
        }
    }

    pub fn failing(data: impl AsRef<[u8]>) -> Self {
        Self {
            fail_at_end: true,
            ..Self::new(data, 1000)
        }
    }
}

impl AsyncRead for Pieces {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.ready = !self.ready;
        if self.ready {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let rest = &self.data[self.position..];
        if rest.is_empty() && self.fail_at_end {
            return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
        }
        let piece = &rest[..rest.len().min(self.step).min(buffer.remaining())];
        buffer.put_slice(piece);
        let length = piece.len();
        self.position += length;
        Poll::Ready(Ok(()))
    }
}

/// Repeats `chunk` forever and counts what was taken.
pub struct Endless {
    pub chunk: Vec<u8>,
    pub taken: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl AsyncRead for Endless {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let length = self.chunk.len().min(buffer.remaining());
        buffer.put_slice(&self.chunk[..length]);
        self.taken
            .fetch_add(length, std::sync::atomic::Ordering::SeqCst);
        Poll::Ready(Ok(()))
    }
}

/// Accepts `room` bytes, a few at a time, then fails.
pub struct Full {
    pub room: usize,
}

impl AsyncWrite for Full {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.room == 0 {
            return Poll::Ready(Err(io::ErrorKind::StorageFull.into()));
        }
        let taken = data.len().min(self.room).min(1000);
        self.room -= taken;
        Poll::Ready(Ok(taken))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// The names in a directory.
pub fn names(directory: &std::path::Path) -> Vec<String> {
    let entries = std::fs::read_dir(directory).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}
