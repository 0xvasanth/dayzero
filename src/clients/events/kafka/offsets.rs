//! Telling the brokers which messages are done.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use rdkafka::{
    TopicPartitionList,
    consumer::{CommitMode, Consumer},
    topic_partition_list::Offset,
};

use super::{KafkaError, blocking::detached, consumer::Client, message::PartitionId};

/// Commit the next offset to read of each partition, and wait up to `limit` for the answer.
///
/// The brokers do not check whether the group still gives a partition to this consumer.
pub(super) async fn commit(
    client: Arc<Client>,
    offsets: BTreeMap<PartitionId, i64>,
    limit: Duration,
) -> Result<(), KafkaError> {
    let committed = detached(limit, move || {
        let mut list = TopicPartitionList::new();
        for ((topic, partition), next) in &offsets {
            list.add_partition_offset(topic, *partition, Offset::Offset(*next))?;
        }
        client.commit(&list, CommitMode::Sync)
    });
    match committed.await {
        Ok(result) => result.map_err(|error| KafkaError::commit(&error)),
        Err(message) => Err(KafkaError::Commit {
            message,
            temporary: true,
        }),
    }
}
