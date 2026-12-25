//! The loop, which starts and stops partitions.

use std::{sync::Arc, time::Duration};

use rdkafka::{consumer::Consumer, error::KafkaError as SdkError};
use tokio::{sync::mpsc, time::Instant};

use super::{
    Handle,
    changes::{Changes, Revoking},
    commits::Commits,
    partitions::Partitions,
    processor::Processor,
};
use crate::clients::events::kafka::{
    KafkaConsumer, KafkaError, RetryDelays,
    consumer::Client,
    context::{Change, partition_ids},
    message::PartitionId,
    settings, until,
};
use crate::config::KafkaConfig;
use crate::runtime::Shutdown;

pub(crate) async fn run(
    consumer: KafkaConsumer,
    shutdown: &Shutdown,
    handle: Handle,
) -> Result<(), KafkaError> {
    // `closer` first, so that it is dropped last if this future is.
    let KafkaConsumer {
        closer,
        client,
        config,
    } = consumer;
    let grace = shutdown.timings().grace_period;
    let mut group = Group::new(client, &config, handle, grace)?;
    tracing::info!(
        group_id = config.group_id,
        concurrency = config.concurrency,
        "kafka consumer started"
    );
    let result = group.drive(shutdown).await;
    drop(group);
    closer
        .close(Duration::from_secs(config.request_timeout_secs))
        .await;
    tracing::info!(group_id = config.group_id, "kafka consumer stopped");
    result
}

/// This member of the consumer group, and the partitions it holds.
struct Group {
    client: Arc<Client>,
    changes: Changes,
    commits: Commits,
    partitions: Partitions,
    /// The next offset to read, after every message that is done.
    done: mpsc::UnboundedReceiver<(PartitionId, i64)>,
    /// How long messages in progress may take at shutdown.
    grace: Duration,
    /// How long they may take when their partition is taken away.
    revoke_limit: Duration,
}

impl Group {
    fn new(
        client: Arc<Client>,
        config: &KafkaConfig,
        handle: Handle,
        grace: Duration,
    ) -> Result<Self, KafkaError> {
        let retry = RetryDelays::from_millis(config.first_pause_ms, config.longest_pause_ms);
        let limit = Duration::from_secs(config.request_timeout_secs);
        let (report, done) = mpsc::unbounded_channel();
        Ok(Self {
            partitions: Partitions::new(Processor::new(config, retry, handle)?, report),
            changes: Changes::take_over(&client)?,
            commits: Commits::new(&client, retry, limit),
            client,
            done,
            grace,
            // The group waits for this interval before it goes on without this member.
            revoke_limit: grace.min(settings::max_poll_interval(config) / 2),
        })
    }

    async fn drive(&mut self, shutdown: &Shutdown) -> Result<(), KafkaError> {
        let client = Arc::clone(&self.client);
        let triggered = shutdown.triggered();
        tokio::pin!(triggered);
        let mut stopping = false;
        let mut deadline = None;
        loop {
            self.finish_revoking().await?;
            if stopping && self.partitions.is_empty() {
                break;
            }
            let revoking = self.changes.revoking.as_ref();
            let revoke_deadline = revoking.and_then(|revoking| revoking.deadline);
            tokio::select! {
                () = &mut triggered, if !stopping => {
                    stopping = true;
                    // `None` if the grace period is endless.
                    deadline = Instant::now().checked_add(self.grace);
                    self.partitions.stop_all();
                }
                () = until(deadline) => {
                    deadline = None;
                    self.partitions.abort_all();
                }
                () = until(revoke_deadline) => self.abort_revoked("took too long"),
                Some(change) = self.changes.next(), if self.changes.revoking.is_none() => {
                    self.change(change, stopping)?;
                }
                Some(()) = self.partitions.ended() => {}
                Some((partition, next)) = self.done.recv() => self.commits.add(partition, next),
                () = self.commits.step() => {}
                error = serve(&client) => return Err(error),
            }
        }
        self.commit_all().await;
        Ok(())
    }

    fn change(&mut self, change: Change, stopping: bool) -> Result<(), KafkaError> {
        match change {
            Change::Assign(ref list) => {
                self.assign(partition_ids(list), stopping)?;
                self.changes.apply(&change)
            }
            Change::Revoke(ref list) => {
                let partitions = partition_ids(list);
                self.partitions.stop(&partitions);
                self.changes.revoking = Some(Revoking {
                    change,
                    partitions,
                    deadline: Instant::now().checked_add(self.revoke_limit),
                });
                if self.client.assignment_lost() {
                    self.abort_revoked("was lost");
                }
                Ok(())
            }
        }
    }

    /// Split the queues before fetching starts, so that no message can arrive on the shared
    /// one.
    fn assign(&mut self, partitions: Vec<PartitionId>, stopping: bool) -> Result<(), KafkaError> {
        for id in partitions {
            let Some(queue) = self.client.split_partition_queue(&id.0, id.1) else {
                return Err(KafkaError::Consume {
                    message: format!("no queue for partition {}/{}", id.0, id.1),
                    temporary: true,
                });
            };
            if !stopping {
                self.partitions.start(id, queue);
            }
        }
        Ok(())
    }

    fn abort_revoked(&mut self, why: &str) {
        if let Some(revoking) = &mut self.changes.revoking {
            revoking.deadline = None;
            self.partitions.abort(&revoking.partitions, why);
        }
    }

    /// Give the revoked partitions up, once none of them has a message in progress.
    async fn finish_revoking(&mut self) -> Result<(), KafkaError> {
        let revoking = self.changes.revoking.as_ref();
        if !revoking.is_some_and(|revoking| self.partitions.have_ended(&revoking.partitions)) {
            return Ok(());
        }
        if !self.client.assignment_lost() {
            self.commit_all().await;
        }
        let Some(revoking) = self.changes.revoking.take() else {
            return Ok(());
        };
        self.collect_done();
        self.commits.forget(&revoking.partitions);
        self.changes.apply(&revoking.change)
    }

    async fn commit_all(&mut self) {
        self.collect_done();
        self.commits.flush().await;
    }

    fn collect_done(&mut self) {
        while let Ok((partition, next)) = self.done.try_recv() {
            self.commits.add(partition, next);
        }
    }
}

/// Keep the client's events going until it fails for good.
async fn serve(client: &Client) -> KafkaError {
    loop {
        match client.recv().await {
            // Every partition has its own queue. Going on would skip this message.
            Ok(_) => {
                return KafkaError::Consume {
                    message: "a message arrived outside its partition's queue".into(),
                    temporary: true,
                };
            }
            Err(error @ SdkError::MessageConsumptionFatal(_)) => {
                return KafkaError::consume(&error);
            }
            // The context has logged it.
            Err(_) => {}
        }
    }
}
