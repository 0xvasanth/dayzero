//! The data of an upload, cut into pieces.

use std::{fmt::Display, pin::Pin, time::Duration};

use bytes::{Bytes, BytesMut};
use crc32c::crc32c_append;
use futures::{Stream, StreamExt};
use tokio::time::timeout;

use crate::clients::providers::gcp::GcpError;

/// Size of each piece of a resumable upload. Must be a multiple of 256 KiB.
pub(super) const PIECE: usize = 8 * 1024 * 1024;

/// The data to upload, read a little ahead.
pub(super) struct Source<'a, S> {
    pub(super) operation: &'a str,
    pub(super) stream: Pin<&'a mut futures::stream::Fuse<S>>,
    /// The longest to wait for more.
    pub(super) pause: Duration,
    pub(super) buffer: BytesMut,
    /// Of everything read so far.
    pub(super) checksum: u32,
    pub(super) ended: bool,
}

impl<S, E> Source<'_, S>
where
    S: Stream<Item = Result<Bytes, E>>,
    E: Display,
{
    /// Read until there is more than one piece, which shows that it is not the last, or
    /// until the end.
    pub(super) async fn fill(&mut self) -> Result<(), GcpError> {
        while self.buffer.len() <= PIECE && !self.ended {
            let failed = |message: String| GcpError::Source {
                operation: self.operation.into(),
                message,
            };
            match timeout(self.pause, self.stream.next()).await {
                Ok(Some(Ok(bytes))) => {
                    self.checksum = crc32c_append(self.checksum, &bytes);
                    self.buffer.extend_from_slice(&bytes);
                }
                Ok(Some(Err(error))) => return Err(failed(error.to_string())),
                Ok(None) => self.ended = true,
                Err(_) => return Err(failed("it stopped sending".into())),
            }
        }
        Ok(())
    }
}
