//! Rows on their way to the background task, and closing it.

use std::{io, sync::Arc, time::Duration};

use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::{Instant, sleep_until};

use crate::clients::analytics::clickhouse::ClickHouseError;

/// Collects rows and inserts them in batches in the background.
///
/// Clones write to the same batches. See [`ClickHouse::inserter`](crate::clickhouse::ClickHouse::inserter).
pub struct Inserter<T> {
    pub(super) queue: mpsc::Sender<Queued<T>>,
    pub(super) control: Arc<Control>,
    pub(super) max_bytes: usize,
}

impl<T> Clone for Inserter<T> {
    fn clone(&self) -> Self {
        Self {
            queue: self.queue.clone(),
            control: Arc::clone(&self.control),
            max_bytes: self.max_bytes,
        }
    }
}

pub(super) struct Queued<T> {
    pub(super) row: T,
    pub(super) bytes: usize,
    /// Gives the bytes back once the row is stored or handed over as failed.
    pub(super) room: OwnedSemaphorePermit,
}

/// What the [`Inserter`] and its background task share.
pub(super) struct Control {
    /// Bytes that may still be queued.
    pub(super) room: Arc<Semaphore>,
    /// Set once, to the time by which everything must be stored.
    close_by: watch::Sender<Option<Instant>>,
    pub(super) done: watch::Sender<bool>,
    pub(super) close_timeout: Duration,
}

impl Control {
    pub(super) fn new(max_bytes: usize, close_timeout: Duration) -> Self {
        Self {
            // One batch being sent and one being filled.
            room: Arc::new(Semaphore::new(max_bytes * 2)),
            close_by: watch::Sender::new(None),
            done: watch::Sender::new(false),
            close_timeout,
        }
    }

    pub(super) async fn close(&self, within: Duration) {
        let deadline = Instant::now() + within;
        self.close_by.send_if_modified(|close_by| {
            let first = close_by.is_none();
            close_by.get_or_insert(deadline);
            first
        });
        // Fails only if the sender is gone, which `self` holds.
        let _ = self.done.subscribe().wait_for(|done| *done).await;
    }

    /// Wait until somebody closes, and return the deadline.
    pub(super) async fn closing(&self) -> Option<Instant> {
        let mut close_by = self.close_by.subscribe();
        // Never an error, because `self` holds the sender.
        let deadline = close_by.wait_for(Option::is_some).await.ok()?;
        *deadline
    }

    /// Wait for the closing deadline. Never returns if nobody closes.
    pub(super) async fn deadline(&self) {
        if let Some(deadline) = self.closing().await {
            sleep_until(deadline).await;
        }
    }
}

impl<T: Serialize> Inserter<T> {
    /// Add a row to the next batch.
    ///
    /// Waits while ClickHouse cannot keep up and the memory limit is reached. Returning
    /// `Ok` means that the row will be stored or passed to `on_failure`, not that it is
    /// stored yet. It is lost if the process is killed before then.
    ///
    /// Fails with [`ClickHouseError::Closed`] after closing. The row was then not taken.
    pub async fn write(&self, row: T) -> Result<(), ClickHouseError> {
        // A row larger than a batch still has to fit.
        let bytes = json_size(&row).clamp(1, self.max_bytes);
        let permits = u32::try_from(bytes).unwrap_or(u32::MAX);
        let room = Arc::clone(&self.control.room).acquire_many_owned(permits);
        let room = room.await.map_err(|_| ClickHouseError::Closed)?;
        let queued = Queued { row, bytes, room };
        let sent = self.queue.send(queued).await;
        sent.map_err(|_| ClickHouseError::Closed)
    }

    /// Store what is left and stop. Returns when every row is stored or was passed to
    /// `on_failure`. Rows that are not stored within `close_timeout_secs` count as failed.
    ///
    /// Only needed without a [`Shutdown`](crate::runtime::Shutdown), for example at the end of a batch job. Dropping
    /// all clones also stores the rest, but there is nothing to wait for.
    pub async fn close(&self) {
        self.control.close(self.control.close_timeout).await;
    }
}

/// The row's size as JSON, which is close enough to limit memory. A row that JSON cannot
/// express counts with its size in memory.
fn json_size<T: Serialize>(row: &T) -> usize {
    struct Count(usize);

    impl io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut count = Count(0);
    match serde_json::to_writer(&mut count, row) {
        Ok(()) => count.0,
        Err(_) => size_of::<T>().max(count.0),
    }
}
