//! The partitions this consumer works on.

use std::{collections::HashMap, sync::Arc};

use futures::{
    FutureExt, StreamExt,
    future::{AbortHandle, Abortable, BoxFuture},
    stream::FuturesUnordered,
};
use rdkafka::consumer::stream_consumer::StreamPartitionQueue;
use tokio::sync::{mpsc, watch};

use super::processor::Processor;
use crate::clients::events::kafka::{KafkaContext, message::PartitionId};

/// Partitions in work, each with a future of its own.
pub(super) struct Partitions {
    processor: Arc<Processor>,
    /// Where partitions send the next offset to read, after every message that is done.
    done: mpsc::UnboundedSender<(PartitionId, i64)>,
    in_work: HashMap<PartitionId, Partition>,
    /// Ends with the partition's name.
    running: FuturesUnordered<BoxFuture<'static, PartitionId>>,
}

struct Partition {
    /// Asks the partition to end after its current message.
    stop: watch::Sender<bool>,
    /// Ends it at once.
    abort: AbortHandle,
}

impl Partitions {
    pub(super) fn new(
        processor: Processor,
        done: mpsc::UnboundedSender<(PartitionId, i64)>,
    ) -> Self {
        Self {
            processor: Arc::new(processor),
            done,
            in_work: HashMap::new(),
            running: FuturesUnordered::new(),
        }
    }

    pub(super) fn start(&mut self, id: PartitionId, queue: StreamPartitionQueue<KafkaContext>) {
        let (stop, stopped) = watch::channel(false);
        let processor = Arc::clone(&self.processor);
        let work = processor.partition(queue, stopped, self.done.clone());
        let (abort, registration) = AbortHandle::new_pair();
        let ended = id.clone();
        let work = Abortable::new(work, registration).map(|_| ended);
        self.running.push(work.boxed());
        self.in_work.insert(id, Partition { stop, abort });
    }

    /// Ask these to end after their current message.
    pub(super) fn stop(&self, ids: &[PartitionId]) {
        for partition in ids.iter().filter_map(|id| self.in_work.get(id)) {
            partition.stop.send_replace(true);
        }
    }

    /// Ask all to end after their current message.
    pub(super) fn stop_all(&self) {
        for partition in self.in_work.values() {
            partition.stop.send_replace(true);
        }
    }

    /// End these at once, and log `why`.
    pub(super) fn abort(&self, ids: &[PartitionId], why: &str) {
        for id in ids {
            if let Some(partition) = self.in_work.get(id) {
                tracing::warn!(
                    topic = id.0,
                    partition = id.1,
                    "kafka partition {why}, its current message will be delivered again"
                );
                partition.abort.abort();
            }
        }
    }

    /// End all at once, because the time to stop is over.
    pub(super) fn abort_all(&self) {
        tracing::warn!(
            unfinished = self.in_work.len(),
            "grace period is over, messages will be delivered again"
        );
        for partition in self.in_work.values() {
            partition.abort.abort();
        }
    }

    /// Wait for the next one to end. `None` if there is none.
    pub(super) async fn ended(&mut self) -> Option<()> {
        let id = self.running.next().await?;
        self.in_work.remove(&id);
        Some(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.in_work.is_empty()
    }

    pub(super) fn have_ended(&self, ids: &[PartitionId]) -> bool {
        ids.iter().all(|id| !self.in_work.contains_key(id))
    }
}
