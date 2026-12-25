//! A queue in Amazon SQS.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use aws_sdk_sqs::{Client, types::QueueAttributeName};

use crate::clients::providers::aws::{endpoint, load, missing_limits};
use crate::clients::queue::client::key_prefix;
use crate::clients::queue::sqs::calls::whole_seconds;
use crate::clients::queue::sqs::check::check_queues;
use crate::clients::queue::sqs::error::{queue_error, settle_error};
use crate::clients::queue::sqs::lease::Leases;
use crate::clients::queue::sqs::send_back::send_back;
use crate::clients::queue::{LeasedJob, QueueError, QueueProvider};
use crate::config::{Config, QueueConfig};

/// The longest that SQS waits for a job to arrive.
const MAX_WAIT: Duration = Duration::from_secs(20);
/// The most jobs SQS hands out at once.
pub(super) const MAX_BATCH: usize = 10;

/// A queue in Amazon SQS.
///
/// The job `make-preview` waits in the SQS queue `{key_prefix}-make-preview`, and moves to
/// `{key_prefix}-make-preview-dlq` when it has failed for good. Create both beforehand, as
/// standard queues. A redrive policy is not needed, because dayzero moves the jobs.
///
/// SQS deletes a job that is older than the retention period of its queue, which is 4 days unless
/// you set another. Give the queue for failed jobs 14 days, the most there is.
///
/// SQS has limits of its own. A try of a job, or the pause after it, ends after 12 hours. Of one
/// name, 120,000 jobs can run or pause at a time. Times are whole seconds, rounded up.
pub struct SqsQueue {
    client: Client,
    key_prefix: String,
    tries: u32,
    pub(super) leases: Leases,
    /// The address of each queue, by its name.
    urls: Mutex<HashMap<String, String>>,
}

impl SqsQueue {
    /// Connect with the AWS settings in `section`, or else with the shared ones in `config`.
    /// Nothing is sent yet.
    pub async fn connect(section: &QueueConfig, config: &Config) -> Result<Self, QueueError> {
        let key_prefix = key_prefix(section)?;
        let aws = &config.aws.with(&section.aws);
        let loaded = load(aws).await.map_err(|reason| {
            QueueError::InvalidConfig(format!("the queue is in SQS, and in `aws` {reason}"))
        })?;
        let mut settings = aws_sdk_sqs::config::Builder::from(&loaded);
        settings.set_endpoint_url(endpoint(aws));
        let client = Client::from_conf(settings.build());
        Ok(Self::from_client(client, key_prefix, config.jobs.tries))
    }

    /// Use an SDK client that the app built. If it has no limit on how long an attempt may take,
    /// the usual limits are added. `tries` is how often a job is tried, `jobs.tries` in the
    /// settings: SQS itself must not give a job up earlier.
    pub fn from_client(client: Client, key_prefix: impl Into<String>, tries: u32) -> Self {
        let client = match missing_limits(client.config().timeout_config()) {
            Some(limits) => {
                Client::from_conf(client.config().to_builder().timeout_config(limits).build())
            }
            None => client,
        };
        Self {
            client,
            key_prefix: key_prefix.into(),
            tries,
            leases: Leases::default(),
            urls: Mutex::default(),
        }
    }

    /// The SDK client, for operations this queue does not wrap. The docs of the module
    /// [`queue`](crate::queue) show how a handler gets at it.
    pub fn client(&self) -> &Client {
        &self.client
    }

    pub(super) fn tries(&self) -> u32 {
        self.tries
    }

    /// The SQS queue where a job waits.
    pub(super) fn waiting_name(&self, job: &str) -> String {
        format!("{}-{job}", self.key_prefix)
    }

    /// The SQS queue for those that failed.
    pub(super) fn failed_name(&self, job: &str) -> String {
        format!("{}-{job}-dlq", self.key_prefix)
    }

    pub(super) fn urls(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.urls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl QueueProvider for SqsQueue {
    async fn send(&self, job: &str, _id: &str, text: &str) -> Result<(), QueueError> {
        self.send_text(&self.waiting_name(job), text).await
    }

    /// Hands out at most 10 jobs at a time, whatever `max` is.
    async fn receive(
        &self,
        job: &str,
        max: usize,
        wait: Duration,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError> {
        if max == 0 {
            return Ok(Vec::new());
        }
        let queue = self.waiting_name(job);
        let started = Instant::now();
        loop {
            let left = wait.saturating_sub(started.elapsed());
            let jobs = self.take(&queue, max, left.min(MAX_WAIT), lease).await?;
            if !jobs.is_empty() || started.elapsed() >= wait {
                return Ok(jobs);
            }
        }
    }

    async fn extend(
        &self,
        job: &str,
        leased: &LeasedJob,
        lease: Duration,
    ) -> Result<Duration, QueueError> {
        let queue = self.waiting_name(job);
        let url = self.url(&queue).await?;
        let seconds = whole_seconds(lease).min(self.leases.longest(leased)?);
        let from = Instant::now();
        let request = self
            .client
            .change_message_visibility()
            .queue_url(url)
            .receipt_handle(&leased.receipt)
            .visibility_timeout(seconds as i32);
        match request.send().await {
            Ok(_) => {
                self.leases.renew(leased, from, seconds);
                Ok(Duration::from_secs(seconds))
            }
            Err(error) => Err(settle_error("extend", &queue, leased, &error)),
        }
    }

    async fn finish(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        self.leases.check(leased)?;
        self.delete(&self.waiting_name(job), leased).await
    }

    /// In two steps. If the program dies between them, the job is moved once more, and stands
    /// twice among the failed ones.
    async fn fail(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        self.leases.check(leased)?;
        // After an outage in the second step, the worker calls this again.
        if !self.leases.is_copied(leased) {
            self.send_text(&self.failed_name(job), &leased.text).await?;
            self.leases.set_copied(leased);
        }
        self.delete(&self.waiting_name(job), leased).await
    }

    /// SQS only estimates this. The number can lag behind by a minute.
    async fn failed(&self, job: &str) -> Result<u64, QueueError> {
        let queue = self.failed_name(job);
        let counts = [
            QueueAttributeName::ApproximateNumberOfMessages,
            QueueAttributeName::ApproximateNumberOfMessagesNotVisible,
        ];
        let request = self
            .client
            .get_queue_attributes()
            .queue_url(self.url(&queue).await?)
            .set_attribute_names(Some(counts.to_vec()));
        let answer = request.send().await;
        let answer = answer.map_err(|error| queue_error("count", &queue, &error))?;
        let found = answer.attributes.unwrap_or_default();
        let count = |name| found.get(name).and_then(|count| count.parse::<u64>().ok());
        Ok(counts.iter().filter_map(count).sum())
    }

    async fn retry_failed(&self, job: &str) -> Result<u64, QueueError> {
        send_back(self, &self.failed_name(job), &self.waiting_name(job)).await
    }

    async fn check(&self, jobs: &[&str]) -> Result<(), QueueError> {
        check_queues(self, jobs).await
    }

    async fn ping(&self) -> Result<(), QueueError> {
        // The credentials may be good for the app's own queues only, so ask for one of these.
        let known = self.urls().keys().next().cloned();
        let queue = known.unwrap_or_else(|| self.waiting_name("health"));
        let request = self.client.get_queue_url().queue_name(&queue);
        let Err(error) = request.send().await else {
            return Ok(());
        };
        match queue_error("find", &queue, &error) {
            // That there is no such queue is an answer too.
            QueueError::Missing(_) if self.urls().is_empty() => Ok(()),
            error => Err(error),
        }
    }
}
