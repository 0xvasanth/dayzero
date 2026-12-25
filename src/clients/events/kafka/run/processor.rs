//! The messages of one partition, in order.

use std::{future::pending, sync::Arc};

use rdkafka::consumer::stream_consumer::StreamPartitionQueue;
use tokio::{
    sync::{Semaphore, mpsc, watch},
    time::sleep,
};

use super::{Handle, dead_letters::DeadLetters};
use crate::clients::events::kafka::{
    KafkaContext, KafkaError, RetryDelays,
    message::{PartitionId, RawMessage},
};
use crate::config::KafkaConfig;

/// What it takes to handle a message. All partitions share one.
pub(super) struct Processor {
    handle: Handle,
    permits: Semaphore,
    tries: u32,
    retry: RetryDelays,
    dead_letters: DeadLetters,
}

impl Processor {
    pub(super) fn new(
        config: &KafkaConfig,
        retry: RetryDelays,
        handle: Handle,
    ) -> Result<Self, KafkaError> {
        Ok(Self {
            handle,
            permits: Semaphore::new(config.concurrency.min(Semaphore::MAX_PERMITS)),
            tries: config.tries,
            retry,
            dead_letters: DeadLetters::new(config, retry)?,
        })
    }

    /// Handle the messages of one partition until told to stop. Every message that is done
    /// with is reported to `done`, as the next offset to read.
    pub(super) async fn partition(
        self: Arc<Self>,
        queue: StreamPartitionQueue<KafkaContext>,
        mut stop: watch::Receiver<bool>,
        done: mpsc::UnboundedSender<(PartitionId, i64)>,
    ) {
        loop {
            let message = tokio::select! {
                biased;
                () = stopped(&mut stop) => return,
                message = queue.recv() => match message {
                    Ok(message) => RawMessage::from_sdk(&message),
                    // The context has logged it.
                    Err(_) => continue,
                },
            };
            let position = message.position.clone();
            if !self.message(message, &mut stop).await {
                return;
            }
            let _ = done.send((position.partition_id(), position.next_offset()));
        }
    }

    /// Returns whether the message is done with, by being handled or dead-lettered.
    async fn message(&self, mut message: RawMessage, stop: &mut watch::Receiver<bool>) -> bool {
        let position = message.position.clone();
        loop {
            let work = match (self.handle)(&message) {
                Ok(work) => work,
                // Trying again would not change the payload.
                Err(reason) => return self.dead_letters.send(message, 0, &reason, stop).await,
            };
            let permit = tokio::select! {
                biased;
                () = stopped(stop) => return false,
                permit = self.permits.acquire() => permit,
            };
            let result = work.await;
            drop(permit);
            let Err(reason) = result else { return true };

            let deliveries = message.delivery_count;
            tracing::warn!(%position, deliveries, reason, "message failed");
            if deliveries >= self.tries {
                let dead_letters = &self.dead_letters;
                return dead_letters.send(message, deliveries, &reason, stop).await;
            }
            tokio::select! {
                biased;
                () = stopped(stop) => return false,
                () = sleep(self.retry.after(deliveries)) => {}
            }
            message.delivery_count += 1;
        }
    }
}

/// Wait until the partition is told to stop.
pub(super) async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        // The sender is gone, which happens only when the partition is dropped too.
        pending().await
    }
}
