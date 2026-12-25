//! A queue in Redis.

use std::{sync::LazyLock, time::Duration};

use async_trait::async_trait;
use redis::{FromRedisValue, Script, ScriptInvocation};
use tokio::time::{Instant, sleep};

use crate::clients::providers::redis::{Redis, RedisError, describe, is_unavailable};
use crate::clients::queue::client::key_prefix;
use crate::clients::queue::{LeasedJob, QueueError, QueueProvider};
use crate::config::{Config, QueueConfig};

/// How often to look for a job. Every job name is asked about this often, by every copy of the
/// app.
const POLL_INTERVAL: Duration = Duration::from_millis(200);
/// The most jobs one script may handle, because Redis does nothing else meanwhile.
const MAX_BATCH: usize = 1000;

static SCRIPT: LazyLock<Script> = LazyLock::new(|| Script::new(include_str!("redis.lua")));

/// A queue in Redis. It needs no preparation.
///
/// The keys of one job start with `{key_prefix:name}`, and `redis.lua` describes them. The braces
/// keep them on one node of a Redis cluster.
///
/// Jobs are as safe as everything else in that Redis: one that writes nothing to disk forgets
/// them when it restarts, and one that deletes keys when its memory is full can delete jobs.
pub struct RedisQueue {
    redis: Redis,
    key_prefix: String,
}

impl RedisQueue {
    /// Connect to the Redis in `section`, or else to the shared one in `config`.
    pub async fn connect(section: &QueueConfig, config: &Config) -> Result<Self, QueueError> {
        let key_prefix = key_prefix(section)?;
        let settings = section.redis.as_ref().or(config.redis.as_ref());
        let settings = settings.ok_or_else(|| {
            QueueError::InvalidConfig(
                "the queue is in Redis, but there is no `redis` section: add one with its `url`"
                    .into(),
            )
        })?;
        let redis = Redis::connect_if_required(settings, section.required).await;
        Ok(Self::new(redis.map_err(connect_error)?, key_prefix))
    }

    /// Use a connection that is already open. Every key starts with `{key_prefix:`.
    pub fn new(redis: Redis, key_prefix: impl Into<String>) -> Self {
        Self {
            redis,
            key_prefix: key_prefix.into(),
        }
    }

    fn key(&self, job: &str, part: &str) -> String {
        format!("{{{}:{job}}}:{part}", self.key_prefix)
    }

    /// Prepare one of the actions in `redis.lua`.
    fn action(&self, job: &str, action: &str) -> ScriptInvocation<'static> {
        let mut script = SCRIPT.prepare_invoke();
        for part in ["due", "tries", "jobs", "failed"] {
            script.key(self.key(job, part));
        }
        script.arg(action);
        script
    }

    async fn run<T: FromRedisValue>(
        &self,
        operation: &'static str,
        script: &ScriptInvocation<'_>,
    ) -> Result<T, QueueError> {
        script
            .invoke_async(&mut self.redis.connection())
            .await
            .map_err(|error| queue_error(operation, &error))
    }

    async fn take(
        &self,
        job: &str,
        max: usize,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError> {
        let mut script = self.action(job, "receive");
        script.arg(max.min(MAX_BATCH)).arg(millis(lease));
        let jobs: Vec<(String, u32, Vec<u8>)> = self.run("receive", &script).await?;
        let leased = jobs.into_iter().map(|(id, tries, text)| LeasedJob {
            receipt: format!("{id}#{tries}"),
            id,
            // Text that is not UTF-8 was not written by dayzero. It then fails to be read, like
            // anything else that is not a job, instead of holding up the others.
            text: String::from_utf8_lossy(&text).into_owned(),
            tries,
        });
        Ok(leased.collect())
    }

    /// Run an action that only the holder of the job may do.
    async fn settle(
        &self,
        job: &str,
        leased: &LeasedJob,
        action: &'static str,
        lease: Duration,
    ) -> Result<(), QueueError> {
        let (id, tries) = leased.receipt.rsplit_once('#').unwrap_or_default();
        let mut script = self.action(job, action);
        script.arg(id).arg(tries).arg(millis(lease));
        match self.run(action, &script).await? {
            true => Ok(()),
            false => Err(QueueError::lease_lost(leased)),
        }
    }

    /// Warn if this Redis may delete jobs to make room.
    async fn check_memory_policy(&self) -> Result<(), QueueError> {
        let mut info = redis::cmd("INFO");
        info.arg("memory");
        match info
            .query_async::<String>(&mut self.redis.connection())
            .await
        {
            Ok(text) if deletes_any_key(&text) => tracing::warn!(
                "Redis deletes any key when its memory is full, and jobs with them: set its \
                 `maxmemory-policy` to `noeviction` or `volatile-lru`"
            ),
            // The login may not be allowed to ask.
            Err(error) if is_unavailable(&error) => return Err(queue_error("check", &error)),
            _ => {}
        }
        Ok(())
    }
}

#[async_trait]
impl QueueProvider for RedisQueue {
    async fn send(&self, job: &str, id: &str, text: &str) -> Result<(), QueueError> {
        let mut script = self.action(job, "send");
        script.arg(id).arg(text);
        self.run("send", &script).await
    }

    async fn receive(
        &self,
        job: &str,
        max: usize,
        wait: Duration,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError> {
        let started = Instant::now();
        loop {
            let jobs = self.take(job, max, lease).await?;
            let left = wait.saturating_sub(started.elapsed());
            if !jobs.is_empty() || left.is_zero() {
                return Ok(jobs);
            }
            sleep(left.min(POLL_INTERVAL)).await;
        }
    }

    async fn extend(
        &self,
        job: &str,
        leased: &LeasedJob,
        lease: Duration,
    ) -> Result<Duration, QueueError> {
        self.settle(job, leased, "extend", lease).await?;
        Ok(lease)
    }

    async fn finish(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        self.settle(job, leased, "finish", Duration::ZERO).await
    }

    async fn fail(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        self.settle(job, leased, "fail", Duration::ZERO).await
    }

    async fn failed(&self, job: &str) -> Result<u64, QueueError> {
        redis::cmd("LLEN")
            .arg(self.key(job, "failed"))
            .query_async(&mut self.redis.connection())
            .await
            .map_err(|error| queue_error("count", &error))
    }

    async fn retry_failed(&self, job: &str) -> Result<u64, QueueError> {
        // Only as many as there are now: one that fails again meanwhile stays failed.
        let all = self.failed(job).await?;
        let mut sent = 0;
        while sent < all {
            let mut script = self.action(job, "retry_failed");
            script.arg((all - sent).min(MAX_BATCH as u64));
            let count: u64 = self.run("retry_failed", &script).await?;
            if count == 0 {
                break;
            }
            sent += count;
        }
        Ok(sent)
    }

    async fn check(&self, _jobs: &[&str]) -> Result<(), QueueError> {
        self.ping().await?;
        self.check_memory_policy().await
    }

    async fn ping(&self) -> Result<(), QueueError> {
        self.redis.ping().await.map_err(connect_error)
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

fn deletes_any_key(info: &str) -> bool {
    info.lines()
        .filter_map(|line| line.strip_prefix("maxmemory_policy:"))
        .any(|policy| policy.starts_with("allkeys-"))
}

fn queue_error(operation: &'static str, error: &redis::RedisError) -> QueueError {
    if is_unavailable(error) {
        QueueError::Unavailable(describe(error))
    } else {
        QueueError::Failed {
            operation,
            message: describe(error),
        }
    }
}

fn connect_error(error: RedisError) -> QueueError {
    match error {
        RedisError::InvalidConfig(reason) => QueueError::InvalidConfig(reason),
        error if error.is_temporary() => QueueError::Unavailable(error.to_string()),
        error => QueueError::Failed {
            operation: "connect",
            message: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::providers::redis::slot::slot;

    #[tokio::test]
    async fn a_cluster_keeps_the_keys_of_one_job_together() {
        let client = redis::Client::open("redis://127.0.0.1:1").unwrap();
        let queue = RedisQueue::new(Redis::from_client(client), "notes");
        let of = |job, part| slot(&queue.key(job, part));
        for part in ["tries", "jobs", "failed"] {
            assert_eq!(
                of("make-preview", part),
                of("make-preview", "due"),
                "{part}"
            );
        }
        assert_ne!(of("send-mail", "due"), of("make-preview", "due"));
    }

    #[test]
    fn only_policies_that_spare_no_key_are_a_danger() {
        let info =
            |policy: &str| format!("# Memory\r\nused_memory:1\r\nmaxmemory_policy:{policy}\r\n");
        for policy in ["allkeys-lru", "allkeys-lfu", "allkeys-random"] {
            assert!(deletes_any_key(&info(policy)), "{policy}");
        }
        for policy in ["noeviction", "volatile-lru", "volatile-ttl"] {
            assert!(!deletes_any_key(&info(policy)), "{policy}");
        }
        assert!(!deletes_any_key("# Memory\r\n"));
    }
}
