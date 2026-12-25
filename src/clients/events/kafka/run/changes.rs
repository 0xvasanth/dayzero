//! Partitions that the group gives and takes.

use std::sync::Arc;

use rdkafka::{consumer::Consumer, error::KafkaResult};
use tokio::{sync::mpsc, time::Instant};

use crate::clients::events::kafka::{
    KafkaError, consumer::Client, context::Change, message::PartitionId,
};

/// Receives the changes, instead of letting the client apply them at once.
pub(super) struct Changes {
    client: Arc<Client>,
    receiver: mpsc::UnboundedReceiver<Change>,
    /// Partitions being given up. The next change waits until that is done.
    pub(super) revoking: Option<Revoking>,
}

pub(super) struct Revoking {
    pub(super) change: Change,
    pub(super) partitions: Vec<PartitionId>,
    /// When to stop waiting for messages in progress.
    pub(super) deadline: Option<Instant>,
}

impl Changes {
    pub(super) fn take_over(client: &Arc<Client>) -> Result<Self, KafkaError> {
        let (sender, receiver) = mpsc::unbounded_channel();
        client.context().set_owner(sender);
        let changes = Self {
            client: Arc::clone(client),
            receiver,
            revoking: None,
        };
        if client.context().holds_any() {
            // Left over from a stream. Joining again gives every partition a fresh start
            // from its committed offset.
            join_again(client).map_err(|error| KafkaError::consume(&error))?;
        }
        Ok(changes)
    }

    /// The next change, once the partitions of the last one are given up.
    pub(super) async fn next(&mut self) -> Option<Change> {
        self.receiver.recv().await
    }

    pub(super) fn apply(&self, change: &Change) -> Result<(), KafkaError> {
        let context = self.client.context();
        context
            .apply(&*self.client, change)
            .map_err(|error| KafkaError::consume(&error))
    }
}

impl Drop for Changes {
    /// Hand control back. A change left unapplied would keep the client from closing.
    fn drop(&mut self) {
        self.receiver.close();
        let revoking = self.revoking.take().map(|revoking| revoking.change);
        let waiting = std::iter::from_fn(|| self.receiver.try_recv().ok());
        for change in revoking.into_iter().chain(waiting).collect::<Vec<_>>() {
            if let Err(error) = self.apply(&change) {
                tracing::warn!(%error, "kafka partitions could not be changed");
            }
        }
    }
}

fn join_again(client: &Client) -> KafkaResult<()> {
    let subscription = client.subscription()?;
    let elements = subscription.elements();
    let topics: Vec<_> = elements.iter().map(|element| element.topic()).collect();
    client.unsubscribe();
    client.subscribe(&topics)
}
