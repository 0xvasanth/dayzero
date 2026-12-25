//! Messages that arrive, and messages to send.

use std::{fmt, time::Duration, time::SystemTime};

use rdkafka::message::{Header, Headers, Message, OwnedHeaders};
use serde::{Serialize, de::DeserializeOwned};

use super::{KafkaError, describe_json};
use crate::runtime::panic;

/// A topic and the number of one of its partitions.
pub(super) type PartitionId = (String, i32);

/// A message with its payload as it arrived.
pub(super) type RawMessage = KafkaMessage<Option<Vec<u8>>>;

/// Where a message is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KafkaPosition {
    /// Topic name.
    pub topic: String,
    /// Partition number.
    pub partition: i32,
    /// Offset within the partition.
    pub offset: i64,
}

impl KafkaPosition {
    pub(super) fn partition_id(&self) -> PartitionId {
        (self.topic.clone(), self.partition)
    }

    /// What to commit once this message is done: the offset of the one after it.
    pub(super) fn next_offset(&self) -> i64 {
        self.offset.saturating_add(1)
    }
}

impl fmt::Display for KafkaPosition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}@{}", self.topic, self.partition, self.offset)
    }
}

/// A received message. Its `Debug` output leaves out the key, headers and payload.
#[derive(Clone)]
#[non_exhaustive]
pub struct KafkaMessage<T> {
    /// Where the message is.
    pub position: KafkaPosition,
    /// The key, if it has one.
    pub key: Option<Vec<u8>>,
    /// Header names and values, in order. A name may appear more than once. A header whose name
    /// is not UTF-8 is left out, which is logged.
    pub headers: Vec<(String, Option<Vec<u8>>)>,
    /// When it was produced, or written, depending on the topic's settings.
    pub timestamp: Option<SystemTime>,
    /// The payload.
    pub payload: T,
    /// Which try at handling the message this is, starting at 1. Kafka does not store it,
    /// so it starts over when the partition moves to another consumer. Always 1 in a stream.
    pub delivery_count: u32,
    /// Which assignment of the partition the message came from.
    pub(super) assignment: Option<u64>,
}

impl<T> KafkaMessage<T> {
    /// The key as text, if it has one and it is UTF-8.
    pub fn key_str(&self) -> Option<&str> {
        std::str::from_utf8(self.key.as_deref()?).ok()
    }

    /// The value of the last header with this name.
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        let mut found = self.headers.iter().rev();
        found.find(|(key, _)| key == name)?.1.as_deref()
    }

    /// The same message with another payload.
    pub(super) fn copy_with<U>(&self, payload: U) -> KafkaMessage<U> {
        KafkaMessage {
            position: self.position.clone(),
            key: self.key.clone(),
            headers: self.headers.clone(),
            timestamp: self.timestamp,
            payload,
            delivery_count: self.delivery_count,
            assignment: self.assignment,
        }
    }
}

impl RawMessage {
    /// The payload, read as JSON. A missing one reads as `null`. The error quotes nothing of it.
    pub(super) fn json<T: DeserializeOwned>(&self) -> Result<T, String> {
        let payload = self.payload.as_deref().unwrap_or(b"null");
        serde_json::from_slice(payload).map_err(|error| describe_json(&error))
    }

    pub(super) fn from_sdk(message: &impl Message) -> Self {
        let position = KafkaPosition {
            topic: message.topic().to_owned(),
            partition: message.partition(),
            offset: message.offset(),
        };
        let millis = message.timestamp().to_millis();
        let since_epoch = millis.and_then(|millis| u64::try_from(millis).ok());
        Self {
            headers: readable_headers(message, &position),
            position,
            key: message.key().map(<[u8]>::to_vec),
            timestamp: since_epoch.and_then(|millis| {
                SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(millis))
            }),
            payload: message.payload().map(<[u8]>::to_vec),
            delivery_count: 1,
            assignment: None,
        }
    }
}

/// The library panics on a header whose name is not UTF-8. Clients in other languages can send
/// one, and without this it would stop the consumer again after every restart.
fn readable_headers(
    message: &impl Message,
    position: &KafkaPosition,
) -> Vec<(String, Option<Vec<u8>>)> {
    let Some(headers) = message.headers() else {
        return Vec::new();
    };
    let read = |index| {
        let header = panic::catch_now(|| {
            let header = headers.get(index);
            (header.key.to_owned(), header.value.map(<[u8]>::to_vec))
        });
        if header.is_err() {
            tracing::warn!(%position, "left out a header whose name is not UTF-8");
        }
        header.ok()
    };
    (0..headers.count()).filter_map(read).collect()
}

impl<T> fmt::Debug for KafkaMessage<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KafkaMessage")
            .field("position", &self.position)
            .field("timestamp", &self.timestamp)
            .field("delivery_count", &self.delivery_count)
            .finish_non_exhaustive()
    }
}

/// A message to send.
///
/// ```
/// use dayzero::kafka::KafkaRecord;
///
/// let order = serde_json::json!({ "id": 42 });
/// let record = KafkaRecord::json("orders", &order)?
///     .key("customer-7") // Messages with the same key stay in order.
///     .header("source", "checkout");
/// # Ok::<(), dayzero::kafka::KafkaError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct KafkaRecord {
    /// Destination topic.
    pub topic: String,
    /// Decides the partition. Messages without one are spread over all partitions.
    pub key: Option<Vec<u8>>,
    /// Header names and values, in order.
    pub headers: Vec<(String, Option<Vec<u8>>)>,
    /// The payload. `None` deletes the key from a compacted topic.
    pub payload: Option<Vec<u8>>,
}

impl KafkaRecord {
    /// A message with `value` as JSON.
    pub fn json(
        topic: impl Into<String>,
        value: &(impl Serialize + ?Sized),
    ) -> Result<Self, KafkaError> {
        let payload =
            serde_json::to_vec(value).map_err(|error| KafkaError::Serialize(error.to_string()))?;
        Ok(Self::bytes(topic, payload))
    }

    /// A message with these bytes.
    pub fn bytes(topic: impl Into<String>, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            topic: topic.into(),
            key: None,
            headers: Vec::new(),
            payload: Some(payload.into()),
        }
    }

    /// Set the key.
    pub fn key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Add a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        self.headers.push((name.into(), Some(value.into())));
        self
    }

    pub(super) fn sdk_headers(&self) -> OwnedHeaders {
        let headers = OwnedHeaders::new_with_capacity(self.headers.len());
        self.headers.iter().fold(headers, |all, (key, value)| {
            all.insert(Header {
                key,
                value: value.as_ref(),
            })
        })
    }
}

impl fmt::Debug for KafkaRecord {
    /// Leaves out the key, headers and payload.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KafkaRecord")
            .field("topic", &self.topic)
            .finish_non_exhaustive()
    }
}
