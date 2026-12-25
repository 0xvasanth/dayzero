//! Messages that are given up on.

use std::time::SystemTime;

use tokio::{sync::watch, time::sleep};

use super::{SHORTEST_PAUSE, processor::stopped};
use crate::clients::events::kafka::{
    KafkaError, KafkaProducer, KafkaRecord, RetryDelays, message::RawMessage, settings,
};
use crate::config::KafkaConfig;

const TOPIC_SUFFIX: &str = ".dlq";
const HEADER_PREFIX: &str = "dead-letter-";
/// Longest reason put in a header, in bytes.
const MAX_REASON: usize = 2000;

/// Sends messages to the dead-letter topic.
pub(super) struct DeadLetters {
    producer: KafkaProducer,
    /// Empty means the message's own topic with the suffix.
    topic: String,
    group_id: String,
    retry: RetryDelays,
}

impl DeadLetters {
    pub(super) fn new(config: &KafkaConfig, retry: RetryDelays) -> Result<Self, KafkaError> {
        Ok(Self {
            producer: KafkaProducer::create(&settings::for_dead_letters(config))?,
            topic: config.dead_letter_topic.clone(),
            group_id: config.group_id.clone(),
            retry,
        })
    }

    /// Send a message until a broker confirms it, or until told to stop. Returns whether it
    /// was confirmed.
    pub(super) async fn send(
        &self,
        message: RawMessage,
        deliveries: u32,
        reason: &str,
        stop: &mut watch::Receiver<bool>,
    ) -> bool {
        let position = message.position.clone();
        let mut record = self.record(message, deliveries, reason);
        let mut is_complete = true;
        let mut failures = 0;
        loop {
            match self.producer.send(record.clone()).await {
                Ok(to) => {
                    tracing::error!(%position, %to, reason, "message dead-lettered");
                    return true;
                }
                Err(error) if is_complete && is_too_large(&error) => {
                    tracing::error!(
                        %position, %error,
                        "the dead letter is too large, so it only says where the message is"
                    );
                    leave_out_content(&mut record);
                    is_complete = false;
                    continue;
                }
                Err(error) => {
                    failures += 1;
                    tracing::error!(
                        %position, %error,
                        "dead letter was not confirmed, the partition waits until it is"
                    );
                }
            }
            tokio::select! {
                biased;
                () = stopped(stop) => return false,
                () = sleep(self.retry.after(failures).max(SHORTEST_PAUSE)) => {}
            }
        }
    }

    fn record(&self, message: RawMessage, deliveries: u32, reason: &str) -> KafkaRecord {
        let position = message.position;
        let topic = match self.topic.as_str() {
            "" => format!("{}{TOPIC_SUFFIX}", position.topic),
            topic => topic.to_owned(),
        };
        let mut headers = message.headers;
        // A message that was put back and failed again tells only about this time.
        headers.retain(|(name, _)| !name.starts_with(HEADER_PREFIX));
        let sent = message
            .timestamp
            .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|since| since.as_millis().to_string());
        let added = [
            ("reason", Some(shortened(reason).to_owned())),
            ("group", Some(self.group_id.clone())),
            ("topic", Some(position.topic)),
            ("partition", Some(position.partition.to_string())),
            ("offset", Some(position.offset.to_string())),
            ("timestamp", sent),
            ("deliveries", Some(deliveries.to_string())),
        ];
        for (name, value) in added {
            if let Some(value) = value {
                headers.push((format!("{HEADER_PREFIX}{name}"), Some(value.into_bytes())));
            }
        }
        KafkaRecord {
            topic,
            key: message.key,
            headers,
            payload: message.payload,
        }
    }
}

fn is_too_large(error: &KafkaError) -> bool {
    matches!(
        error,
        KafkaError::Send {
            too_large: true,
            ..
        }
    )
}

/// Keep only the headers that say why the message failed and where it came from.
fn leave_out_content(record: &mut KafkaRecord) {
    record.key = None;
    record.payload = None;
    let headers = &mut record.headers;
    headers.retain(|(name, _)| name.starts_with(HEADER_PREFIX));
}

fn shortened(reason: &str) -> &str {
    let mut end = reason.len().min(MAX_REASON);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rdkafka::mocking::MockCluster;
    use rdkafka::types::{RDKafkaApiKey, RDKafkaRespErr};
    use tokio::time::timeout;

    use super::*;
    use crate::clients::events::kafka::KafkaPosition;

    /// The app may send once somebody has added the permission, without a restart.
    #[tokio::test]
    async fn a_dead_letter_outlasts_a_fatal_error_of_its_producer() {
        let cluster = MockCluster::new(1).unwrap();
        cluster.create_topic("t.dlq", 1, 1).unwrap();
        let refused = RDKafkaRespErr::RD_KAFKA_RESP_ERR_CLUSTER_AUTHORIZATION_FAILED;
        cluster.request_errors(RDKafkaApiKey::InitProducerId, &[refused; 2]);
        let config = KafkaConfig {
            brokers: vec![cluster.bootstrap_servers()],
            ..Default::default()
        };
        let dead_letters = DeadLetters::new(&config, RetryDelays::from_millis(100, 100)).unwrap();
        let message = RawMessage {
            position: KafkaPosition {
                topic: "t".into(),
                partition: 0,
                offset: 7,
            },
            key: None,
            headers: Vec::new(),
            timestamp: None,
            payload: Some(b"1".to_vec()),
            delivery_count: 1,
            assignment: None,
        };
        let (_stop, mut stopped) = watch::channel(false);
        let sent = dead_letters.send(message, 1, "no such customer", &mut stopped);
        let confirmed = timeout(Duration::from_secs(20), sent).await;
        assert!(confirmed.expect("the partition waits for good"));
    }
}
