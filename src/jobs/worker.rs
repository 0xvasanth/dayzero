//! The loop that takes jobs from a queue and runs them.

use std::{fmt::Display, future::Future, future::pending, sync::Arc, time::Duration};

use futures::{StreamExt, stream::FuturesUnordered};
use tokio::time::{Instant, sleep};

use crate::clients::queue::{Queue, QueueError};
use crate::config::JobsConfig;
use crate::jobs::held::Held;
use crate::jobs::message::JobMessage;
use crate::runtime::attempt::{RetryDelays, until};
use crate::runtime::{Shutdown, add};

/// How long one `receive` waits for a job. An idle worker takes up to this long to stop,
/// because cutting a `receive` short could lose the jobs it was about to return.
const RECEIVE_WAIT: Duration = Duration::from_secs(2);
/// The pauses between calls to a queue that cannot be reached.
pub(super) const RECONNECT: RetryDelays =
    RetryDelays::new(Duration::from_millis(500), Duration::from_secs(30));

/// Takes the jobs of one name from a [`Queue`] and runs a function on each.
///
/// Most apps need none of their own: [`Jobs`](crate::jobs::Jobs) starts one for each job, hands
/// its handler the clients it asks for, and checks the names and the clients beforehand. This is
/// for work that needs the whole [`JobMessage`], such as its `id`.
///
/// # What a job can rely on
///
/// - It runs at least once, and sometimes twice, so it has to be safe to repeat. Jobs can also
///   overtake each other.
/// - When it fails, it is tried again. The pauses grow, and with the default settings the tries
///   cover about an hour. An error, a panic and content that cannot be read are failures.
/// - After the last try it moves to the failed jobs. That is logged as an error, and counted as
///   `jobs_failed_total` with the feature `metrics`. [`Queue::retry_failed`] sends it back.
/// - When the program dies in the middle of a job, another copy starts that job again within a
///   minute. A long job that is still running is left alone.
/// - Every name has a queue of its own, so a slow job does not hold up the others.
///
/// ```
/// use dayzero::config::JobsConfig;
/// use dayzero::jobs::{JobMessage, Worker};
/// use dayzero::queue::{JobName, MemoryQueue, Queue};
/// use dayzero::runtime::{Shutdown, ShutdownTimings};
///
/// const PREVIEW: JobName<i64> = JobName::new("make-preview");
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> dayzero::Result<()> {
/// let queue = Queue::new(MemoryQueue::new());
/// queue.send(PREVIEW, 42).await?;
///
/// let shutdown = Shutdown::new(ShutdownTimings::default());
/// let stop = shutdown.clone();
/// Worker::new(queue, PREVIEW.as_str(), &JobsConfig::default())?
///     .run(&shutdown, move |message: JobMessage| {
///         let stop = stop.clone();
///         async move {
///             let note: i64 = message.content()?;
///             println!("making a preview of note {note}");
///             stop.trigger(); // Only so that this example ends.
///             Ok::<_, dayzero::Error>(())
///         }
///     })
///     .await;
/// # Ok(())
/// # }
/// ```
pub struct Worker {
    pub(super) queue: Queue,
    pub(super) job: String,
    pub(super) tries: u32,
    pub(super) lease: Duration,
    pub(super) pauses: RetryDelays,
    concurrency: usize,
}

impl Worker {
    /// A worker for the jobs of one name. Fails if a setting is out of range.
    pub fn new(
        queue: Queue,
        job: impl Into<String>,
        config: &JobsConfig,
    ) -> Result<Self, QueueError> {
        for (setting, is_zero) in [
            ("concurrency", config.concurrency == 0),
            ("tries", config.tries == 0),
            ("lease_secs", config.lease_secs == 0),
        ] {
            if is_zero {
                return Err(QueueError::InvalidConfig(format!(
                    "`jobs.{setting}` must be at least 1"
                )));
            }
        }
        Ok(Self {
            queue,
            job: job.into(),
            tries: config.tries,
            lease: Duration::from_secs(config.lease_secs),
            pauses: RetryDelays::new(
                Duration::from_secs(config.first_pause_secs),
                Duration::from_secs(config.longest_pause_secs),
            ),
            concurrency: config.concurrency,
        })
    }

    /// Run jobs until shutdown begins.
    ///
    /// From then on no more jobs are taken, and those that run have `grace_period` to finish.
    /// What still runs after that is stopped, and starts again elsewhere when its lease ends.
    ///
    /// While the queue cannot be reached, this keeps trying.
    pub async fn run<F, Fut, E>(self, shutdown: &Shutdown, work: F)
    where
        F: Fn(JobMessage) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display + 'static,
    {
        let work = Arc::new(work);
        let worker = &self;
        let mut running = FuturesUnordered::new();
        let mut receiving = None;
        let mut failures = 0;
        let mut deadline: Option<Instant> = None;
        let triggered = shutdown.triggered();
        tokio::pin!(triggered);
        tracing::info!(
            job = self.job,
            concurrency = self.concurrency,
            "waiting for jobs"
        );

        loop {
            if deadline.is_some() && receiving.is_none() && running.is_empty() {
                break;
            }
            let free = worker.concurrency.saturating_sub(running.len());
            if deadline.is_none() && receiving.is_none() && free > 0 {
                let retry = failures;
                receiving = Some(Box::pin(async move {
                    if retry > 0 {
                        sleep(RECONNECT.after(retry)).await;
                    }
                    let queue = worker.queue.provider();
                    queue
                        .receive(&worker.job, free, RECEIVE_WAIT, worker.lease)
                        .await
                }));
            }
            tokio::select! {
                () = &mut triggered, if deadline.is_none() => {
                    deadline = Some(add(Instant::now(), shutdown.timings().grace_period));
                    if failures > 0 {
                        // The queue cannot be reached, so nothing is likely to arrive.
                        receiving = None;
                    }
                }
                () = until(deadline) => {
                    tracing::warn!(
                        job = self.job,
                        unfinished = running.len(),
                        "the grace period is over, so unfinished jobs will start again elsewhere"
                    );
                    break;
                }
                received = async {
                    match receiving.as_mut() {
                        Some(receive) => receive.await,
                        None => pending().await,
                    }
                } => {
                    receiving = None;
                    match received {
                        // Jobs that were taken run even if shutdown has begun: giving them back
                        // would use up one of their tries.
                        Ok(jobs) => {
                            failures = 0;
                            let lease_end = add(Instant::now(), worker.lease);
                            running.extend(jobs.into_iter().map(|leased| {
                                Held { worker, leased, lease_end }.run(&work)
                            }));
                        }
                        Err(error) => {
                            failures += 1;
                            tracing::warn!(job = self.job, %error, "could not take jobs, trying again");
                        }
                    }
                }
                Some(()) = running.next(), if !running.is_empty() => {}
            }
        }
        tracing::info!(job = self.job, "no longer waiting for jobs");
    }
}
