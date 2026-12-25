//! Starting an inserter, and closing it on shutdown.

use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use ::clickhouse::{RowOwned, RowWrite};
use serde::Serialize;
use tokio::{sync::mpsc, time::Instant};

use crate::clients::analytics::clickhouse::insert::{check_row_type, quote};
use crate::clients::analytics::clickhouse::inserter::queue::Control;
use crate::clients::analytics::clickhouse::inserter::worker::{Batch, Worker};
use crate::clients::analytics::clickhouse::{
    ClickHouse, ClickHouseError, FailedBatch, Inserter, InserterConfig,
};
use crate::runtime::{Shutdown, time_to_wait};

/// The time limit that all inserters of a client share when the app stops. They close one after
/// the other, so if the server hangs, the first one must not use up the time that the others need
/// to hand back their rows.
#[derive(Default)]
pub(in crate::clients::analytics::clickhouse) struct Closing {
    /// When the last cleanup ends, and by when its inserters have to be closed.
    last: Mutex<Option<(Instant, Instant)>>,
}

impl Closing {
    /// How long an inserter may still take to store its rows, in a cleanup that ends at `end`.
    fn time_left(&self, end: Instant) -> Duration {
        let now = Instant::now();
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let close_by = match *last {
            Some((known, close_by)) if known == end => close_by,
            // The first inserter of this cleanup. A client can outlive the one before.
            _ => now + time_to_wait(end),
        };
        *last = Some((end, close_by));
        close_by.saturating_duration_since(now)
    }
}

impl ClickHouse {
    /// Start a background task that inserts rows into `table` in batches.
    ///
    /// Batches that fail are logged and passed to `on_failure`, which decides what to do:
    /// store them elsewhere, send them again or drop them. They are not repeated
    /// automatically. While `on_failure` runs, no other batch is sent.
    ///
    /// On `shutdown`, the rest is stored in a cleanup hook within the closing time limit, which
    /// all inserters of a client share. Whatever is not stored by then also goes to
    /// `on_failure`. Create the inserter before anything that writes to it: hooks run in
    /// reverse, so the writers then stop first.
    ///
    /// ```no_run
    /// # use dayzero::clickhouse::{ClickHouse, ClickHouseError, InserterConfig};
    /// # use dayzero::runtime::{Shutdown, ShutdownTimings};
    /// # #[derive(clickhouse::Row, serde::Serialize)]
    /// # struct Visit { user_id: u64 }
    /// # async fn example(clickhouse: ClickHouse) -> Result<(), ClickHouseError> {
    /// # let shutdown = Shutdown::new(ShutdownTimings::default());
    /// let config = InserterConfig::default();
    /// let visits = clickhouse.inserter("visits", &config, &shutdown, |failed| async move {
    ///     tracing::error!(rows = failed.rows.len(), "visits lost");
    /// })?;
    /// visits.write(Visit { user_id: 7 }).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Must be called inside a Tokio runtime.
    pub fn inserter<T, F, Fut>(
        &self,
        table: &str,
        config: &InserterConfig,
        shutdown: &Shutdown,
        on_failure: F,
    ) -> Result<Inserter<T>, ClickHouseError>
    where
        T: RowOwned + RowWrite + Serialize + Send + Sync + 'static,
        F: Fn(FailedBatch<T>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        config.check()?;
        check_row_type::<T>()?;
        quote(table)?;
        let (queue, receiver) = mpsc::channel(config.max_rows);
        let close_timeout = Duration::from_secs(config.close_timeout_secs);
        let control = Arc::new(Control::new(config.max_bytes, close_timeout));
        let worker = Worker {
            client: self.clone(),
            table: table.to_owned(),
            config: config.clone(),
            queue: receiver,
            control: Arc::clone(&control),
            on_failure: Arc::new(on_failure),
            batch: Batch::default(),
        };
        tokio::spawn(worker.run());

        let (hook, closing) = (Arc::clone(&control), Arc::clone(&self.closing));
        let name = format!("clickhouse inserter for {table}");
        shutdown.on_cleanup_until(name, move |end| async move {
            hook.close(close_timeout.min(closing.time_left(end))).await;
        });
        Ok(Inserter {
            queue,
            control,
            max_bytes: config.max_bytes,
        })
    }
}
