//! What dayzero adds to the library's clients.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use rdkafka::{
    ClientContext, TopicPartitionList,
    consumer::{BaseConsumer, Consumer, ConsumerContext, RebalanceProtocol},
    error::{KafkaError as SdkError, KafkaResult, RDKafkaErrorCode as Code},
    types::RDKafkaRespErr,
};
use tokio::sync::{mpsc, watch};

use super::{KafkaPosition, message::PartitionId};

/// Logs the problems of a client, and keeps track of the partitions a consumer holds.
///
/// It is here only because it is part of the type that
/// [`KafkaProducer::client`](super::KafkaProducer::client) and
/// [`KafkaConsumer::client`](super::KafkaConsumer::client) return.
#[derive(Clone)]
pub struct KafkaContext(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// The last one the client reported.
    problem: watch::Sender<Option<Problem>>,
    partitions: Mutex<Partitions>,
}

#[derive(Clone)]
pub(super) struct Problem {
    /// The broker answered and refused the login, as opposed to a call not getting through.
    pub(super) is_refusal: bool,
    pub(super) message: String,
}

#[derive(Default)]
struct Partitions {
    /// Partitions held now, each with a number that is new for every assignment.
    held: HashMap<PartitionId, u64>,
    assignments: u64,
    /// Set by a loop that decides itself when to give partitions up.
    owner: Option<mpsc::UnboundedSender<Change>>,
}

/// A change to the partitions of a consumer. The group waits until it is applied.
pub(super) enum Change {
    Assign(TopicPartitionList),
    Revoke(TopicPartitionList),
}

impl KafkaContext {
    pub(super) fn new() -> Self {
        Self(Arc::default())
    }

    /// Problems that the client reports from now on.
    pub(super) fn problems(&self) -> watch::Receiver<Option<Problem>> {
        self.0.problem.subscribe()
    }

    /// Send changes to `owner` instead of applying them at once, for as long as it receives.
    pub(super) fn set_owner(&self, owner: mpsc::UnboundedSender<Change>) {
        self.partitions().owner = Some(owner);
    }

    /// Tell the client about a change, which lets the group go on.
    pub(super) fn apply(
        &self,
        client: &impl Consumer<KafkaContext>,
        change: &Change,
    ) -> KafkaResult<()> {
        let cooperative = matches!(client.rebalance_protocol(), RebalanceProtocol::Cooperative);
        match change {
            Change::Assign(list) => {
                tracing::info!(partitions = %names(list), "kafka partitions assigned");
                self.hold(list);
                if cooperative {
                    client.incremental_assign(list)
                } else {
                    client.assign(list)
                }
            }
            Change::Revoke(list) => {
                tracing::info!(partitions = %names(list), "kafka partitions given up");
                if cooperative {
                    let given_up = partition_ids(list);
                    self.partitions()
                        .held
                        .retain(|partition, _| !given_up.contains(partition));
                    client.incremental_unassign(list)
                } else {
                    self.partitions().held.clear();
                    client.unassign()
                }
            }
        }
    }

    /// The number of the assignment that a position belongs to, if its partition is held.
    pub(super) fn assignment(&self, position: &KafkaPosition) -> Option<u64> {
        let held = &self.partitions().held;
        held.get(&position.partition_id()).copied()
    }

    pub(super) fn holds_any(&self) -> bool {
        !self.partitions().held.is_empty()
    }

    fn hold(&self, list: &TopicPartitionList) {
        let mut partitions = self.partitions();
        partitions.assignments += 1;
        let assignment = partitions.assignments;
        let assigned = partition_ids(list).into_iter();
        partitions
            .held
            .extend(assigned.map(|partition| (partition, assignment)));
    }

    fn partitions(&self) -> MutexGuard<'_, Partitions> {
        self.0
            .partitions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The partitions in a list.
pub(super) fn partition_ids(list: &TopicPartitionList) -> Vec<PartitionId> {
    list.elements()
        .iter()
        .map(|element| (element.topic().to_owned(), element.partition()))
        .collect()
}

fn names(list: &TopicPartitionList) -> String {
    let names: Vec<_> = partition_ids(list)
        .iter()
        .map(|(topic, partition)| format!("{topic}/{partition}"))
        .collect();
    names.join(", ")
}

impl ClientContext for KafkaContext {
    fn error(&self, error: SdkError, reason: &str) {
        tracing::warn!(%error, reason, "kafka client reported a problem");
        let is_refusal = matches!(
            error.rdkafka_error_code(),
            Some(Code::Authentication | Code::SaslAuthenticationFailed)
        );
        self.0.problem.send_replace(Some(Problem {
            is_refusal,
            message: reason.to_owned(),
        }));
    }
}

impl ConsumerContext for KafkaContext {
    fn rebalance(
        &self,
        client: &BaseConsumer<Self>,
        event: RDKafkaRespErr,
        list: &mut TopicPartitionList,
    ) {
        let change = match event {
            RDKafkaRespErr::RD_KAFKA_RESP_ERR__ASSIGN_PARTITIONS => Change::Assign(list.clone()),
            _ => Change::Revoke(list.clone()),
        };
        let owner = self.partitions().owner.clone();
        let change = match owner {
            Some(owner) => match owner.send(change) {
                Ok(()) => return,
                // The loop has ended.
                Err(unsent) => unsent.0,
            },
            None => change,
        };
        if let Err(error) = self.apply(client, &change) {
            tracing::error!(%error, "kafka partitions could not be changed");
        }
    }
}
