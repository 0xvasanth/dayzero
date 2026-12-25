//! The background task that fills batches and sends them.

use std::{future::Future, sync::Arc, time::Duration};

use ::clickhouse::{RowOwned, RowWrite};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio::time::{Instant, sleep_until};

use crate::clients::analytics::clickhouse::inserter::queue::{Control, Queued};
use crate::clients::analytics::clickhouse::{
    ClickHouse, ClickHouseError, FailedBatch, InserterConfig,
};
use crate::types::random_id;

pub(super) struct Batch<T> {
    rows: Vec<T>,
    bytes: usize,
    room: Option<OwnedSemaphorePermit>,
    /// When the first row arrived.
    started: Option<Instant>,
}

impl<T> Default for Batch<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            bytes: 0,
            room: None,
            started: None,
        }
    }
}

pub(super) struct Worker<T, F> {
    pub(super) client: ClickHouse,
    pub(super) table: String,
    pub(super) config: InserterConfig,
    pub(super) queue: mpsc::Receiver<Queued<T>>,
    pub(super) control: Arc<Control>,
    pub(super) on_failure: Arc<F>,
    pub(super) batch: Batch<T>,
}

impl<T, F> Drop for Worker<T, F> {
    /// Runs after a panic too, so that closing never waits for a task that is gone.
    fn drop(&mut self) {
        self.control.room.close();
        self.control.done.send_replace(true);
    }
}

impl<T, F, Fut> Worker<T, F>
where
    T: RowOwned + RowWrite + Serialize + Send + Sync + 'static,
    F: Fn(FailedBatch<T>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    pub(super) async fn run(mut self) {
        let control = Arc::clone(&self.control);
        let max_delay = Duration::from_millis(self.config.max_delay_ms);
        loop {
            let due = self.batch.started.map(|started| started + max_delay);
            tokio::select! {
                biased;
                _ = control.closing() => break,
                () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    self.flush().await;
                }
                queued = self.queue.recv() => match queued {
                    Some(queued) => self.add(queued).await,
                    None => break,
                },
            }
        }
        // Refuse new rows and wake waiting writers, then take what was accepted before.
        self.queue.close();
        self.control.room.close();
        while let Some(queued) = self.queue.recv().await {
            self.add(queued).await;
        }
        self.flush().await;
    }

    async fn add(&mut self, queued: Queued<T>) {
        let batch = &mut self.batch;
        batch.started.get_or_insert_with(Instant::now);
        batch.rows.push(queued.row);
        batch.bytes += queued.bytes;
        match &mut batch.room {
            Some(room) => room.merge(queued.room),
            None => batch.room = Some(queued.room),
        }
        if batch.rows.len() >= self.config.max_rows || batch.bytes >= self.config.max_bytes {
            self.flush().await;
        }
    }

    async fn flush(&mut self) {
        let batch = std::mem::take(&mut self.batch);
        if batch.rows.is_empty() {
            return;
        }
        let token = random_id();
        let insert = self
            .client
            .insert_with_token(&self.table, &batch.rows, &token);
        let result = tokio::select! {
            biased;
            () = self.control.deadline() => Err(ClickHouseError::Closed),
            result = insert => result,
        };
        let (table, rows) = (self.table.as_str(), batch.rows.len());
        let Err(error) = result else {
            tracing::debug!(table, rows, "clickhouse batch stored");
            return;
        };
        tracing::error!(table, rows, %error, "clickhouse batch failed");
        let failed = FailedBatch {
            rows: batch.rows,
            error,
            token,
        };
        // In a task of its own, so that a panic does not end this one.
        let on_failure = Arc::clone(&self.on_failure);
        let handled = tokio::spawn(async move { on_failure(failed).await }).await;
        if let Err(error) = handled {
            tracing::error!(table, rows, %error, "handling a failed clickhouse batch failed");
        }
    }
}
