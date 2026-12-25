//! The client that a handler asks for, whichever provider the settings name.

use std::sync::Arc;

use serde::Serialize;

use crate::clients::queue::stored::StoredJob;
use crate::clients::queue::{JobName, MemoryQueue, QueueError, QueueProvider};
use crate::config::{Config, QueueConfig, QueueKind};
use crate::context::RequestId;
use crate::runtime::HealthCheck;

/// Sends jobs to run in the background. Clones share one connection.
#[derive(Clone)]
pub struct Queue {
    provider: Arc<dyn QueueProvider>,
}

impl Queue {
    /// Use a provider of your own.
    pub fn new(provider: impl QueueProvider) -> Self {
        Self {
            provider: Arc::new(provider),
        }
    }

    /// Connect to the provider that the settings name.
    ///
    /// Redis is the one in the shared `redis` section and SQS uses the shared `aws` section,
    /// unless `section` has settings of its own for them.
    #[allow(unused_variables)] // Without a provider's feature, nothing reads the shared sections.
    pub async fn connect(section: &QueueConfig, config: &Config) -> Result<Self, QueueError> {
        match section.provider {
            #[cfg(feature = "redis")]
            QueueKind::Redis => {
                let queue = crate::clients::queue::RedisQueue::connect(section, config).await?;
                Ok(Self::new(queue))
            }
            #[cfg(not(feature = "redis"))]
            QueueKind::Redis => Err(missing_feature("redis")),
            #[cfg(feature = "sqs")]
            QueueKind::Sqs => {
                let queue = crate::clients::queue::SqsQueue::connect(section, config).await?;
                Ok(Self::new(queue))
            }
            #[cfg(not(feature = "sqs"))]
            QueueKind::Sqs => Err(missing_feature("sqs")),
            QueueKind::Memory => Ok(Self::new(MemoryQueue::new())),
        }
    }

    /// Send a job. It runs in the background, in this copy of the app or in another one.
    ///
    /// The job keeps the ID of the request that sends it, so that its log lines name that
    /// request.
    pub async fn send<T: Serialize>(&self, job: JobName<T>, content: T) -> crate::Result<()> {
        let job = job.as_str();
        let unusable = |error: serde_json::Error| QueueError::Content(error.to_string());
        // As a value first: what it cannot hold, the program that runs the job could not read.
        let content = serde_json::to_value(content).map_err(unusable)?;
        let stored = StoredJob::new(content, RequestId::current());
        let text = serde_json::to_string(&stored).map_err(unusable)?;
        self.provider.send(job, &stored.id, &text).await?;
        tracing::debug!(job, id = stored.id, "job sent");
        Ok(())
    }

    /// Check that every queue these jobs need is there. SQS needs two for each job, created
    /// beforehand, and [`QueueError::Missing`] names those that are not there.
    pub async fn check(&self, jobs: &[&str]) -> Result<(), QueueError> {
        self.provider.check(jobs).await
    }

    /// How many jobs of this name have failed for good.
    pub async fn failed(&self, job: &str) -> Result<u64, QueueError> {
        self.provider.failed(job).await
    }

    /// Send every failed job of this name back to run again, with all its tries ahead of it.
    /// Returns how many there were.
    pub async fn retry_failed(&self, job: &str) -> Result<u64, QueueError> {
        self.provider.retry_failed(job).await
    }

    /// The check for the health address, named `queue`: does the service answer?
    pub fn health(&self) -> HealthCheck {
        let provider = Arc::clone(&self.provider);
        HealthCheck::new("queue", move || {
            let provider = Arc::clone(&provider);
            async move { provider.ping().await }
        })
    }

    pub(crate) fn provider(&self) -> &dyn QueueProvider {
        &*self.provider
    }
}

impl From<Arc<dyn QueueProvider>> for Queue {
    /// Share a provider that the app also uses itself.
    fn from(provider: Arc<dyn QueueProvider>) -> Self {
        Self { provider }
    }
}

/// What starts the name of every queue. Without it, two apps that share one Redis or one AWS
/// account would run each other's jobs.
#[cfg(any(feature = "redis", feature = "sqs"))]
pub(super) fn key_prefix(section: &QueueConfig) -> Result<String, QueueError> {
    if section.key_prefix.is_empty() {
        return Err(QueueError::InvalidConfig(
            "`queue.key_prefix` is empty: give it the name of the app".into(),
        ));
    }
    Ok(section.key_prefix.clone())
}

#[cfg(any(not(feature = "redis"), not(feature = "sqs")))]
fn missing_feature(feature: &str) -> QueueError {
    QueueError::InvalidConfig(crate::clients::missing_feature("queue", feature))
}
