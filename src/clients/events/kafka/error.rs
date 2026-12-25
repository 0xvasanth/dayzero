//! What can go wrong with Kafka.

use rdkafka::error::{KafkaError as SdkError, RDKafkaErrorCode as Code};

use super::{KafkaMessage, KafkaPosition};
use crate::config::kafka::is_secret;

/// Errors from [`KafkaProducer`](super::KafkaProducer) and
/// [`KafkaConsumer`](super::KafkaConsumer). None of them contains a password or any part of
/// a message.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KafkaError {
    /// The settings cannot be used.
    #[error("invalid kafka settings: {0}")]
    InvalidConfig(String),
    /// No broker answered.
    #[error("kafka connection to {brokers} failed: {message}")]
    #[non_exhaustive]
    Connect {
        /// The configured brokers.
        brokers: String,
        /// What went wrong.
        message: String,
        /// Whether trying again may work.
        temporary: bool,
    },
    /// The payload could not be turned into JSON.
    #[error("kafka payload could not be serialized: {0}")]
    Serialize(String),
    /// Too many messages are waiting to be delivered. The message was not sent. Slow down,
    /// or raise `queue.buffering.max.messages` in `options`.
    #[error("kafka producer queue is full, message for {topic} was not sent")]
    #[non_exhaustive]
    QueueFull {
        /// Where the message was going.
        topic: String,
    },
    /// A message was not confirmed. After a timeout it may still have been written.
    #[error("kafka send to {topic} failed: {message}")]
    #[non_exhaustive]
    Send {
        /// Where the message was going.
        topic: String,
        /// What went wrong.
        message: String,
        /// Whether trying again may work.
        temporary: bool,
        /// Whether the message is larger than the settings or the topic allow.
        too_large: bool,
    },
    /// Messages were still unconfirmed when `flush` ran out of time.
    #[error("kafka flush timed out with {unsent} messages unconfirmed")]
    #[non_exhaustive]
    Flush {
        /// How many messages.
        unsent: usize,
    },
    /// Receiving failed. Unless `temporary` is false, the stream goes on.
    #[error("kafka consumer failed: {message}")]
    #[non_exhaustive]
    Consume {
        /// What went wrong.
        message: String,
        /// Whether trying again may work.
        temporary: bool,
    },
    /// A message could not be decoded. The stream goes on with the next one. Commit
    /// `message` to skip it for good.
    #[error("kafka message {} could not be decoded: {reason}", message.position)]
    #[non_exhaustive]
    Decode {
        /// The message as it arrived.
        message: Box<KafkaMessage<Option<Vec<u8>>>>,
        /// What is wrong with it.
        reason: String,
    },
    /// The partition has moved to another consumer since the message was received, so its
    /// offset was not committed. The message will be delivered there again.
    #[error("kafka partition of {position} now belongs to another consumer")]
    #[non_exhaustive]
    PartitionLost {
        /// The message.
        position: KafkaPosition,
    },
    /// An offset could not be committed.
    #[error("kafka commit failed: {message}")]
    #[non_exhaustive]
    Commit {
        /// What went wrong.
        message: String,
        /// Whether trying again may work.
        temporary: bool,
    },
}

impl KafkaError {
    /// Whether trying again later may work.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Connect { temporary, .. }
            | Self::Send { temporary, .. }
            | Self::Consume { temporary, .. }
            | Self::Commit { temporary, .. } => *temporary,
            Self::QueueFull { .. } | Self::Flush { .. } => true,
            Self::InvalidConfig(_)
            | Self::Serialize(_)
            | Self::Decode { .. }
            | Self::PartitionLost { .. } => false,
        }
    }

    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidConfig(message.into())
    }

    /// An error from creating a client.
    pub(super) fn create(error: SdkError) -> Self {
        Self::InvalidConfig(describe(&error))
    }

    pub(super) fn send(topic: &str, error: &SdkError) -> Self {
        let topic = topic.into();
        if error.rdkafka_error_code() == Some(Code::QueueFull) {
            return Self::QueueFull { topic };
        }
        Self::Send {
            topic,
            message: describe(error),
            // The producer replaces a client that has failed for good.
            temporary: is_temporary(error) || error.rdkafka_error_code() == Some(Code::Fatal),
            too_large: matches!(
                error.rdkafka_error_code(),
                Some(Code::MessageSizeTooLarge | Code::MessageBatchTooLarge)
            ),
        }
    }

    pub(super) fn consume(error: &SdkError) -> Self {
        Self::Consume {
            message: describe(error),
            temporary: is_temporary(error),
        }
    }

    pub(super) fn commit(error: &SdkError) -> Self {
        Self::Commit {
            message: describe(error),
            temporary: is_temporary(error),
        }
    }
}

impl From<KafkaError> for crate::Error {
    /// A 503 if trying again may work, otherwise a 500, with the cause in the log only.
    fn from(error: KafkaError) -> Self {
        Self::from_service("kafka", &error, error.is_temporary())
    }
}

/// Describe an error. The SDK's own text for a bad setting contains the value.
pub(super) fn describe(error: &SdkError) -> String {
    match error {
        SdkError::ClientConfig(_, _, name, _) if is_secret(name) => {
            format!("{name} was not accepted")
        }
        SdkError::ClientConfig(_, reason, name, _) => format!("{name}: {reason}"),
        _ => error.to_string(),
    }
}

pub(super) fn is_temporary(error: &SdkError) -> bool {
    if matches!(
        error,
        SdkError::MessageConsumptionFatal(_) | SdkError::ClientConfig(..) | SdkError::Nul(_)
    ) {
        return false;
    }
    !matches!(
        error.rdkafka_error_code(),
        Some(
            Code::Fatal
                | Code::Authentication
                | Code::SaslAuthenticationFailed
                | Code::UnsupportedSASLMechanism
                | Code::TopicAuthorizationFailed
                | Code::GroupAuthorizationFailed
                | Code::ClusterAuthorizationFailed
                | Code::InvalidTopic
                | Code::InvalidArgument
                | Code::InvalidConfig
                | Code::InvalidGroupId
                | Code::InvalidRecord
                | Code::MessageSizeTooLarge
                | Code::MessageBatchTooLarge
                | Code::PolicyViolation
                | Code::UnknownTopic
                | Code::UnknownPartition
                | Code::UnsupportedCompressionType
                | Code::UnsupportedFeature
                | Code::UnsupportedVersion
        )
    )
}
