//! Committing the offsets of messages that are done.

use std::{collections::BTreeMap, future::pending, sync::Arc, time::Duration};

use futures::{FutureExt, future::BoxFuture};
use tokio::time::{Instant, sleep_until, timeout};

use super::SHORTEST_PAUSE;
use crate::clients::events::kafka::{
    KafkaError, RetryDelays, consumer::Client, message::PartitionId, offsets,
};

/// Offsets to commit, by partition.
type Offsets = BTreeMap<PartitionId, i64>;

/// Sends one request at a time. Offsets that arrive meanwhile share the next.
pub(super) struct Commits {
    client: Arc<Client>,
    /// The latest offset of each partition, until a request has confirmed it.
    unconfirmed: Offsets,
    /// The request on its way, which ends with what it asked for.
    request: Option<BoxFuture<'static, (Offsets, Result<(), KafkaError>)>>,
    failures: u32,
    not_before: Instant,
    retry: RetryDelays,
    /// How long a request may take.
    limit: Duration,
}

impl Commits {
    pub(super) fn new(client: &Arc<Client>, retry: RetryDelays, limit: Duration) -> Self {
        Self {
            client: Arc::clone(client),
            unconfirmed: BTreeMap::new(),
            request: None,
            failures: 0,
            not_before: Instant::now(),
            retry,
            limit,
        }
    }

    pub(super) fn add(&mut self, partition: PartitionId, next: i64) {
        self.unconfirmed.insert(partition, next);
    }

    /// Leave out partitions that now belong to another consumer. Trying again for them would
    /// overwrite what that one has committed.
    pub(super) fn forget(&mut self, partitions: &[PartitionId]) {
        self.unconfirmed
            .retain(|partition, _| !partitions.contains(partition));
    }

    /// Make progress, or wait forever if there is nothing to do. Can be cancelled.
    pub(super) async fn step(&mut self) {
        if let Some(request) = &mut self.request {
            let (sent, result) = request.await;
            self.request = None;
            match result {
                Ok(()) => {
                    self.failures = 0;
                    // What has moved on since then needs another request.
                    self.unconfirmed
                        .retain(|partition, next| sent.get(partition) != Some(next));
                }
                Err(error) => {
                    self.failures += 1;
                    let pause = self.retry.after(self.failures).max(SHORTEST_PAUSE);
                    self.not_before = Instant::now() + pause;
                    tracing::warn!(%error, "kafka offsets were not committed, trying again");
                }
            }
        } else if self.unconfirmed.is_empty() {
            pending().await
        } else {
            sleep_until(self.not_before).await;
            let (client, limit) = (Arc::clone(&self.client), self.limit);
            let sent = self.unconfirmed.clone();
            let request = async move {
                let result = offsets::commit(client, sent.clone(), limit).await;
                (sent, result)
            };
            self.request = Some(request.boxed());
        }
    }

    /// Commit everything, however often it takes within the time for one request.
    pub(super) async fn flush(&mut self) {
        let limit = self.limit;
        self.not_before = Instant::now();
        let everything = async {
            while self.request.is_some() || !self.unconfirmed.is_empty() {
                self.step().await;
                // The usual pause can be longer than all the time there is.
                self.not_before = self.not_before.min(Instant::now() + limit / 10);
            }
        };
        if timeout(limit, everything).await.is_err() {
            tracing::warn!("kafka offsets were not committed, messages will be delivered again");
        }
    }
}
