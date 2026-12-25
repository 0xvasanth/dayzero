//! Running one piece of background work, and waiting between tries.

use std::{fmt::Display, future::Future, future::pending, sync::Arc, time::Duration};

use tokio::{
    task::JoinHandle,
    time::{Instant, sleep_until},
};
use tracing::Instrument;

use crate::error::log_context_of;
use crate::runtime::backoff;

/// Wait until `deadline`, or forever if there is none.
pub(crate) async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

/// Delays between tries, shared by the job and Kafka loops.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetryDelays {
    first: Duration,
    max: Duration,
}

impl RetryDelays {
    pub(crate) const fn new(first: Duration, max: Duration) -> Self {
        Self { first, max }
    }

    // Kafka's settings are in milliseconds.
    #[cfg_attr(not(feature = "kafka"), allow(dead_code))]
    pub(crate) fn from_millis(first: u64, max: u64) -> Self {
        Self::new(Duration::from_millis(first), Duration::from_millis(max))
    }

    /// The delay after failure number `failures`, counted from 1.
    pub(crate) fn after(&self, failures: u32) -> Duration {
        backoff(failures.saturating_sub(1), self.first, self.max)
    }
}

/// Run a handler once, turning an error or a panic into its text.
#[cfg_attr(not(feature = "kafka"), allow(dead_code))]
pub(crate) async fn attempt<M, F, Fut, E>(
    handler: &Arc<F>,
    message: M,
    kind: &str,
    id: &str,
) -> Result<(), String>
where
    M: Send + 'static,
    F: Fn(M) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Display + 'static,
{
    // The same fields as `log::instrument_work`, without its two lines per message.
    let span = tracing::error_span!("work", kind, id);
    let handler = Arc::clone(handler);
    let work = async move { log_failure(handler(message).await) };
    run_apart(work.instrument(span)).await
}

/// Logs what an [`Error`](crate::Error) holds for developers, while the log lines still carry the
/// name of the work. Its text, which the loop that started the work logs, leaves that out.
pub(crate) fn log_failure<E: 'static>(mut outcome: Result<(), E>) -> Result<(), E> {
    if let Err(error) = &mut outcome {
        log_context_of(error);
    }
    outcome
}

/// Run `work` as a task of its own, turning an error or a panic into its text.
///
/// It can then use another thread and cannot hold up the loop that started it. Dropping this
/// future stops the work at its next `await`.
pub(crate) async fn run_apart<Fut, E>(work: Fut) -> Result<(), String>
where
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Display,
{
    struct AbortOnDrop(JoinHandle<Result<(), String>>);

    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    let work = async move { work.await.map_err(|error| error.to_string()) };
    let mut task = AbortOnDrop(tokio::spawn(work));
    match (&mut task.0).await {
        Ok(result) => result,
        // Names the panic message.
        Err(error) => Err(error.to_string()),
    }
}
