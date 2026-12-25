//! Messages as a stream, for an app that handles and commits them itself.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use futures::{Stream, StreamExt};
use rdkafka::consumer::Consumer;
use serde::de::DeserializeOwned;

use super::{KafkaConsumer, KafkaError, KafkaMessage, message::RawMessage, offsets};

impl KafkaConsumer {
    /// Messages with a JSON payload. A missing payload decodes as `null`.
    ///
    /// A message that does not decode is a [`KafkaError::Decode`], which holds the message
    /// and its position; the next item is the message after it. Nothing is committed until
    /// [`commit`](Self::commit) is called. Take the next message at least every 5 minutes
    /// (`max.poll.interval.ms`), or the group gives the partitions to another consumer.
    ///
    /// ```no_run
    /// use dayzero::kafka::{KafkaConsumer, KafkaError};
    /// use futures::StreamExt;
    ///
    /// # async fn example(consumer: KafkaConsumer) -> Result<(), KafkaError> {
    /// let mut messages = consumer.messages::<serde_json::Value>();
    /// while let Some(message) = messages.next().await {
    ///     match message {
    ///         Ok(message) => {
    ///             println!("{}: {}", message.position, message.payload);
    ///             consumer.commit(&message).await?;
    ///         }
    ///         Err(KafkaError::Decode { message, reason, .. }) => {
    ///             eprintln!("skipping {}: {reason}", message.position);
    ///             consumer.commit(&message).await?;
    ///         }
    ///         Err(error) if error.is_temporary() => eprintln!("{error}"),
    ///         Err(error) => return Err(error),
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn messages<T: DeserializeOwned>(
        &self,
    ) -> impl Stream<Item = Result<KafkaMessage<T>, KafkaError>> + Send + Unpin + '_ {
        self.raw_messages().map(|message| {
            let message = message?;
            match message.json() {
                Ok(payload) => Ok(message.copy_with(payload)),
                Err(reason) => Err(KafkaError::Decode {
                    message: Box::new(message),
                    reason,
                }),
            }
        })
    }

    /// Messages as they are, for payloads that are not JSON. Otherwise the same as
    /// [`messages`](Self::messages).
    pub fn raw_messages(
        &self,
    ) -> impl Stream<Item = Result<KafkaMessage<Option<Vec<u8>>>, KafkaError>> + Send + Unpin + '_
    {
        self.client.stream().map(|message| {
            let mut message =
                RawMessage::from_sdk(&message.map_err(|error| KafkaError::consume(&error))?);
            message.assignment = self.client.context().assignment(&message.position);
            Ok(message)
        })
    }

    /// Record that this message and all before it in its partition are done, so that they
    /// are not delivered again. Fails with [`KafkaError::PartitionLost`] if the partition
    /// has moved to another consumer.
    pub async fn commit<T>(&self, message: &KafkaMessage<T>) -> Result<(), KafkaError> {
        let position = &message.position;
        let assignment = self.client.context().assignment(position);
        if assignment.is_none() || assignment != message.assignment {
            return Err(KafkaError::PartitionLost {
                position: position.clone(),
            });
        }
        let next = BTreeMap::from([(position.partition_id(), position.next_offset())]);
        let limit = Duration::from_secs(self.config.request_timeout_secs);
        offsets::commit(Arc::clone(&self.client), next, limit).await
    }
}
