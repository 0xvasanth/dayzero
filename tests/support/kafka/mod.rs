//! Helpers for the Kafka tests.
#![allow(dead_code)]

pub mod odd_header;

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

use dayzero::config::KafkaConfig;
use dayzero::kafka::{KafkaConsumer, KafkaMessage, KafkaProducer, KafkaRecord};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use futures::StreamExt;
use rdkafka::{
    ClientConfig, Offset, TopicPartitionList,
    admin::{
        AdminClient, AdminOptions, AlterConfig, NewTopic, ResourceSpecifier, TopicReplication,
    },
    client::DefaultClientContext,
    consumer::{BaseConsumer, Consumer},
};
use tokio::time::{Instant, sleep, timeout};

#[path = "../clients/mod.rs"]
pub mod common;

pub const LIMIT: Duration = Duration::from_secs(40);

pub fn brokers() -> String {
    std::env::var("DAYZERO_TEST_KAFKA_BROKERS").unwrap_or_else(|_| "127.0.0.1:56092".into())
}

/// A topic and group of its own for one test.
pub struct Fixture {
    pub topic: String,
    pub config: KafkaConfig,
    pub producer: KafkaProducer,
}

fn admin() -> AdminClient<DefaultClientContext> {
    let mut client = ClientConfig::new();
    client.set("bootstrap.servers", brokers()).create().unwrap()
}

impl Drop for Fixture {
    /// Delete the topics. The broker has room for only so many partitions.
    fn drop(&mut self) {
        let dead = format!("{}.dlq", self.topic);
        let topics = [self.topic.as_str(), &dead];
        let options = AdminOptions::new().request_timeout(Some(Duration::from_secs(5)));
        let _ = futures::executor::block_on(admin().delete_topics(&topics, &options));
    }
}

/// `None` if there is no broker. The dead-letter topic is created too.
pub async fn fixture(partitions: i32) -> Option<Fixture> {
    if !common::available("Kafka", &brokers()).await {
        return None;
    }
    let topic = common::unique("dayzero-test");
    let admin = admin();
    let dead = format!("{topic}.dlq");
    let topics = [
        NewTopic::new(&topic, partitions, TopicReplication::Fixed(1)),
        NewTopic::new(&dead, 1, TopicReplication::Fixed(1)),
    ];
    for created in admin
        .create_topics(&topics, &AdminOptions::new())
        .await
        .unwrap()
    {
        created.unwrap();
    }
    let config = KafkaConfig {
        required: true,
        brokers: vec![brokers()],
        group_id: common::unique("dayzero-group"),
        first_pause_ms: 20,
        longest_pause_ms: 100,
        tries: 3,
        options: BTreeMap::from([
            // So that a crashed member is noticed quickly.
            ("session.timeout.ms".into(), "6000".into()),
            ("heartbeat.interval.ms".into(), "500".into()),
        ]),
        ..Default::default()
    };
    // Consumer options would only make the producer log warnings.
    let producer = KafkaProducer::connect(&KafkaConfig {
        options: BTreeMap::new(),
        ..config.clone()
    })
    .await
    .unwrap();
    Some(Fixture {
        topic,
        config,
        producer,
    })
}

impl Fixture {
    pub async fn consumer(&self) -> KafkaConsumer {
        KafkaConsumer::connect(&self.config, &[&self.topic])
            .await
            .unwrap()
    }

    /// Send JSON numbers with one key, so to one partition.
    pub async fn send(&self, key: &str, numbers: impl IntoIterator<Item = u64>) {
        for number in numbers {
            let record = KafkaRecord::json(&self.topic, &number).unwrap().key(key);
            self.producer.send(record).await.unwrap();
        }
    }

    /// Everything on the dead-letter topic, once there are `count` messages.
    pub async fn dead_letters(&self, count: usize) -> Vec<KafkaMessage<Option<Vec<u8>>>> {
        let config = KafkaConfig {
            group_id: common::unique("dayzero-dlq"),
            ..self.config.clone()
        };
        let consumer = KafkaConsumer::connect(&config, &[&format!("{}.dlq", self.topic)])
            .await
            .unwrap();
        let messages: Vec<_> = timeout(
            LIMIT,
            consumer
                .raw_messages()
                .map(Result::unwrap)
                .take(count)
                .collect(),
        )
        .await
        .expect("dead letters");
        messages
    }

    /// Let the dead-letter topic refuse what is larger than this.
    pub async fn limit_dead_letters(&self, bytes: u32) {
        let (topic, bytes) = (format!("{}.dlq", self.topic), bytes.to_string());
        let limit = AlterConfig::new(ResourceSpecifier::Topic(&topic));
        let limit = limit.set("max.message.bytes", &bytes);
        let changed = admin().alter_configs([&limit], &AdminOptions::new()).await;
        changed.unwrap().remove(0).unwrap();
    }

    /// The group's committed offset of each partition.
    pub async fn committed(&self, partitions: i32) -> Vec<Option<i64>> {
        committed(&self.config, &self.topic, partitions).await
    }
}

/// What the group in `config` has committed for each partition of `topic`.
pub async fn committed(config: &KafkaConfig, topic: &str, partitions: i32) -> Vec<Option<i64>> {
    let (brokers, group) = (config.brokers.join(","), config.group_id.clone());
    let topic = topic.to_owned();
    tokio::task::spawn_blocking(move || {
        let consumer: BaseConsumer = ClientConfig::new()
            .set("bootstrap.servers", brokers)
            .set("group.id", group)
            .create()
            .unwrap();
        let mut list = TopicPartitionList::new();
        list.add_partition_range(&topic, 0, partitions - 1);
        let found = consumer
            .committed_offsets(list, Duration::from_secs(10))
            .unwrap();
        let offsets = found.elements().into_iter().map(|e| match e.offset() {
            Offset::Offset(offset) => Some(offset),
            _ => None,
        });
        offsets.collect()
    })
    .await
    .unwrap()
}

pub fn shutdown_within(grace_period: Duration) -> Shutdown {
    Shutdown::new(ShutdownTimings {
        grace_period,
        ..Default::default()
    })
}

/// What handlers saw, in order.
pub struct Seen<T>(Arc<Mutex<Vec<T>>>);

impl<T> Clone for Seen<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Clone> Seen<T> {
    pub fn new() -> Self {
        Self(Arc::default())
    }

    pub fn push(&self, item: T) {
        self.0.lock().unwrap().push(item);
    }

    pub fn all(&self) -> Vec<T> {
        self.0.lock().unwrap().clone()
    }

    pub async fn wait_for(&self, count: usize) -> Vec<T> {
        eventually("handled messages", || async {
            (self.all().len() >= count).then(|| self.all())
        })
        .await
    }
}

/// Ask until there is an answer.
pub async fn eventually<T, F: Future<Output = Option<T>>>(what: &str, ask: impl Fn() -> F) -> T {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(answer) = ask().await {
            return answer;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(20)).await;
    }
}
