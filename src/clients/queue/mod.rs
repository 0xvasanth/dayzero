//! The queue that background jobs wait in.
//!
//! A handler asks for [`Queue`] and sends a job by its [`JobName`]:
//!
//! ```
//! use dayzero::queue::{JobName, MemoryQueue, Queue};
//!
//! /// Makes a small version of the picture with this id.
//! const PREVIEW: JobName<i64> = JobName::new("make-preview");
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> dayzero::Result<()> {
//! let queue = Queue::new(MemoryQueue::new());
//! queue.send(PREVIEW, 42).await
//! # }
//! ```
//!
//! The settings say where the jobs wait: in [`RedisQueue`], [`SqsQueue`] or [`MemoryQueue`].
//! An app can also bring a [`QueueProvider`] of its own. [`Worker`](crate::jobs::Worker) takes
//! the jobs out again and runs them, and says what a job can rely on.
//!
//! # Calls to SQS that `Queue` does not have
//!
//! Build the [`SqsQueue`] in the app, and make the [`Queue`] from it. It takes the place of the
//! one from the settings, and every handler can ask for both:
//!
//! ```no_run
//! # #[cfg(feature = "sqs")]
//! # mod example {
//! use std::sync::Arc;
//!
//! use dayzero::config::Config;
//! use dayzero::prelude::*;
//! use dayzero::queue::{QueueProvider, SqsQueue};
//!
//! async fn sqs(config: Config) -> Result<Arc<SqsQueue>> {
//!     let section = config.queue.as_ref();
//!     let section = section.ok_or(Error::start("the settings have no section `queue`"))?;
//!     Ok(Arc::new(SqsQueue::connect(section, &config).await?))
//! }
//!
//! async fn queue(State(sqs): State<Arc<SqsQueue>>) -> Result<Queue> {
//!     Ok(Queue::from(sqs as Arc<dyn QueueProvider>))
//! }
//!
//! async fn count_queues(State(sqs): State<Arc<SqsQueue>>) -> Result<String> {
//!     let queues = sqs.client().list_queues().send().await;
//!     let queues = queues.map_err(Error::internal)?;
//!     Ok(queues.queue_urls().len().to_string())
//! }
//!
//! pub fn app() -> App {
//!     App::new("notes")
//!         .provide(sqs)
//!         .provide(queue)
//!         .routes(Routes::new("/queues").get("/", count_queues, Access::needs("queues:read")))
//! }
//! # }
//! ```

mod client;
mod error;
mod job_name;
mod memory;
#[cfg(feature = "redis")]
mod redis;
#[cfg(feature = "sqs")]
mod sqs;
pub(crate) mod stored;

pub use client::Queue;
pub use error::QueueError;
pub use job_name::JobName;
pub use memory::MemoryQueue;
#[cfg(feature = "redis")]
pub use redis::RedisQueue;
#[cfg(feature = "sqs")]
pub use sqs::SqsQueue;

use std::{fmt, time::Duration};

use async_trait::async_trait;

/// A job that one worker holds for a limited time, its lease.
#[derive(Clone)]
pub struct LeasedJob {
    /// What the service calls the job. Only for the logs.
    pub id: String,
    /// Proves who holds the job. Every try has another one, and only the provider reads it.
    pub receipt: String,
    /// The text that was sent.
    pub text: String,
    /// Which try this is, starting at 1.
    pub tries: u32,
}

impl fmt::Debug for LeasedJob {
    /// Leaves out the text, which may be private.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeasedJob")
            .field("id", &self.id)
            .field("tries", &self.tries)
            .finish_non_exhaustive()
    }
}

/// A service that keeps jobs until they have run.
///
/// It only keeps them. How often a job is tried, how long the pauses are and when it is given
/// up is the same for every provider, and [`Worker`](crate::jobs::Worker) sees to it.
///
/// # What a provider promises
///
/// 1. Every job name has a queue of its own, and a second one for its failed jobs.
/// 2. A job is handed out until [`finish`](Self::finish) or [`fail`](Self::fail) ends it. That
///    can be more than once, and in any order.
/// 3. A job that was handed out is hidden from all other workers until its lease ends. Then it
///    is handed out again, with [`tries`](LeasedJob::tries) one higher. Hidden jobs do not hold
///    up the others.
/// 4. Once a lease has ended, `extend`, `finish` and `fail` return [`QueueError::LeaseLost`]
///    and change nothing, whoever holds the job now.
/// 5. All of this survives a restart of the app.
///
/// An app can bring its own. The trait needs `#[async_trait]`, from the crate `async-trait` in the
/// `Cargo.toml` of the app, and [`App::provide`](crate::App::provide) takes the [`Queue`] around
/// it. [`EmailProvider`](crate::email::EmailProvider) has an example.
#[async_trait]
pub trait QueueProvider: Send + Sync + 'static {
    /// Add a job to the queue of `job`. Its `id` is new, and also stands in `text`, so a service
    /// that makes ids of its own need not keep it.
    async fn send(&self, job: &str, id: &str, text: &str) -> Result<(), QueueError>;

    /// Lease up to `max` jobs for the time `lease`. Waits up to `wait` for the first one, and
    /// returns nothing if none arrives.
    async fn receive(
        &self,
        job: &str,
        max: usize,
        wait: Duration,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError>;

    /// Let the lease end `lease` from now, not `lease` after its current end. A long job renews
    /// its lease this way, and a failed one gets its pause.
    ///
    /// Returns how long the lease lasts now. That is less than `lease` when the service does not
    /// allow more, and tells the worker when to stop the job.
    async fn extend(
        &self,
        job: &str,
        leased: &LeasedJob,
        lease: Duration,
    ) -> Result<Duration, QueueError>;

    /// Remove a job that is done.
    async fn finish(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError>;

    /// Move a job to the failed ones.
    async fn fail(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError>;

    /// How many failed jobs of this name there are.
    async fn failed(&self, job: &str) -> Result<u64, QueueError>;

    /// Put every failed job of this name back into its queue, with all its tries ahead of it.
    /// Returns how many there were.
    async fn retry_failed(&self, job: &str) -> Result<u64, QueueError>;

    /// Check that everything these jobs need is there. [`QueueError::Missing`] names every
    /// queue that is not.
    async fn check(&self, jobs: &[&str]) -> Result<(), QueueError>;

    /// Ask the service whether it answers.
    async fn ping(&self) -> Result<(), QueueError>;
}
