//! Sending messages.

use std::{
    mem,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use rdkafka::{
    ClientConfig,
    error::KafkaResult,
    metadata::Metadata,
    producer::{FutureProducer, FutureRecord, Producer},
};

use super::{
    KafkaContext, KafkaError, KafkaPosition, KafkaRecord,
    check::{self, HEALTH_TIMEOUT},
    settings,
};
use crate::config::KafkaConfig;
use crate::runtime::{HealthCheck, Shutdown, time_to_wait};

/// How long a client is kept, even if it has failed for good. The cause may last, and each new
/// client starts threads and connections of its own.
const SHORTEST_LIFE: Duration = Duration::from_secs(1);

/// Sends messages. Clones share one connection.
///
/// Every message is written once and in order, even when the client has to send it again
/// after a network failure, and is confirmed by all in-sync replicas.
///
/// Some failures end the library's client for good, such as a missing permission to send. The
/// messages of that moment fail and are not sent again. Within a second, a new client takes over.
///
/// ```no_run
/// use dayzero::config::KafkaConfig;
/// use dayzero::kafka::{KafkaProducer, KafkaRecord};
///
/// # async fn example(shutdown: dayzero::runtime::Shutdown) -> Result<(), dayzero::kafka::KafkaError> {
/// let producer = KafkaProducer::connect(&KafkaConfig::default()).await?;
/// producer.flush_on_shutdown(&shutdown);
///
/// let order = serde_json::json!({ "id": 42 });
/// let position = producer
///     .send(KafkaRecord::json("orders", &order)?.key("customer-7"))
///     .await?;
/// println!("written to {position}");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct KafkaProducer {
    current: Arc<Mutex<Current>>,
    /// What every new client is created with.
    settings: Arc<ClientConfig>,
    /// Shared with the clients, which have no way to give it back.
    context: KafkaContext,
}

/// The client in use.
struct Current {
    client: FutureProducer<KafkaContext>,
    since: Instant,
}

impl KafkaProducer {
    /// Create a producer, and ask for up to `connect_timeout_secs` whether a broker answers.
    ///
    /// If none does, this is an error when the settings say `required`. Otherwise a warning is
    /// logged, and the producer connects once a broker is there. Settings that cannot work are
    /// always an error.
    pub async fn connect(config: &KafkaConfig) -> Result<Self, KafkaError> {
        let producer = Self::create(config)?;
        check::at_start(&producer.context, config, producer.fetch()).await?;
        Ok(producer)
    }

    /// Create a producer that connects in the background.
    pub(super) fn create(config: &KafkaConfig) -> Result<Self, KafkaError> {
        let context = KafkaContext::new();
        let settings = settings::producer(config)?;
        let client = settings
            .create_with_context(context.clone())
            .map_err(KafkaError::create)?;
        let since = Instant::now();
        Ok(Self {
            current: Arc::new(Mutex::new(Current { client, since })),
            settings: Arc::new(settings),
            context,
        })
    }

    /// The client of the library `rdkafka`, for anything this type does not cover.
    ///
    /// Ask for it each time instead of keeping it. After an error that the library calls fatal, a
    /// client refuses every further message, and this gives out a new one.
    pub fn client(&self) -> FutureProducer<KafkaContext> {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.since.elapsed() >= SHORTEST_LIFE
            && let Some((_, reason)) = current.client.client().fatal_error()
        {
            self.replace(&mut current, &reason);
        }
        current.client.clone()
    }

    /// Put a new client in the place of one that has failed for good.
    fn replace(&self, current: &mut Current, reason: &str) {
        current.since = Instant::now();
        match self.settings.create_with_context(self.context.clone()) {
            Ok(new) => {
                tracing::warn!(reason, "kafka producer failed for good, starting a new one");
                let failed = mem::replace(&mut current.client, new);
                // Closing it can block for 100 milliseconds. Without a thread, that happens here.
                let thread = std::thread::Builder::new().name("kafka".into());
                let _ = thread.spawn(move || drop(failed));
            }
            Err(error) => {
                let error = KafkaError::create(error);
                tracing::error!(%error, reason, "kafka producer failed for good");
            }
        }
    }

    /// Send a message and wait until the brokers have confirmed it, for at most
    /// `send_timeout_secs`. Returns where it was written.
    ///
    /// To send many messages quickly, run several `send` calls at the same time. If the
    /// returned future is dropped, the message may still be sent. Dropping the last clone of
    /// the producer discards messages that are not sent yet.
    pub async fn send(&self, record: KafkaRecord) -> Result<KafkaPosition, KafkaError> {
        let mut message = FutureRecord::<[u8], [u8]>::to(&record.topic);
        message.key = record.key.as_deref();
        message.payload = record.payload.as_deref();
        if !record.headers.is_empty() {
            message.headers = Some(record.sdk_headers());
        }
        match self.client().send(message, Duration::ZERO).await {
            Ok(written) => Ok(KafkaPosition {
                topic: record.topic,
                partition: written.partition,
                offset: written.offset,
            }),
            Err((error, _)) => Err(KafkaError::send(&record.topic, &error)),
        }
    }

    /// Wait up to `limit` until every message handed over so far is confirmed or failed.
    /// Messages still wait for `linger.ms` first, which is 5 milliseconds unless changed.
    pub async fn flush(&self, limit: Duration) -> Result<(), KafkaError> {
        let client = self.client();
        let flushing = client.clone();
        let flushed: Result<KafkaResult<()>, _> =
            tokio::task::spawn_blocking(move || flushing.flush(limit)).await;
        match flushed {
            Ok(Ok(())) => Ok(()),
            _ => Err(KafkaError::Flush {
                unsent: usize::try_from(client.in_flight_count()).unwrap_or(0),
            }),
        }
    }

    /// [`flush`](Self::flush) as a cleanup hook of `shutdown`. It takes at most three quarters
    /// of the time that is left of the `cleanup_timeout`, so that the hooks after it still run.
    /// This only matters for messages that nothing is waiting for, because
    /// [`send`](Self::send) already waits.
    pub fn flush_on_shutdown(&self, shutdown: &Shutdown) {
        let producer = self.clone();
        shutdown.on_cleanup_until("kafka producer", move |end| async move {
            if let Err(error) = producer.flush(time_to_wait(end)).await {
                tracing::error!(%error, "kafka messages may be lost");
            }
        });
    }

    /// A check named `kafka` that a broker answers.
    pub fn health(&self) -> HealthCheck {
        let producer = self.clone();
        HealthCheck::new("kafka", move || {
            let producer = producer.clone();
            async move {
                let fetch = producer.fetch();
                check::check(&producer.context, "the brokers", HEALTH_TIMEOUT, fetch).await
            }
        })
        .with_timeout(HEALTH_TIMEOUT + Duration::from_millis(500))
    }

    /// A request to the brokers. Asking about one topic would create it.
    fn fetch(&self) -> impl FnOnce(Duration) -> KafkaResult<Metadata> + Send + 'static {
        let client = self.client();
        move |limit| client.client().fetch_metadata(None, limit)
    }
}

#[cfg(test)]
mod tests {
    use rdkafka::mocking::MockCluster;
    use rdkafka::producer::DefaultProducerContext;
    use rdkafka::types::{RDKafkaApiKey, RDKafkaRespErr};
    use tokio::time::sleep;

    use super::*;

    type Cluster = MockCluster<'static, DefaultProducerContext>;

    /// A cluster that refuses to let the next `times` clients send, as one without the permission
    /// for it. The library calls this a fatal error.
    async fn refusing(times: usize) -> (Cluster, KafkaProducer) {
        let cluster = MockCluster::new(1).unwrap();
        cluster.create_topic("t", 1, 1).unwrap();
        let refused = RDKafkaRespErr::RD_KAFKA_RESP_ERR_CLUSTER_AUTHORIZATION_FAILED;
        cluster.request_errors(RDKafkaApiKey::InitProducerId, &vec![refused; times]);
        let config = KafkaConfig {
            brokers: vec![cluster.bootstrap_servers()],
            ..Default::default()
        };
        let producer = KafkaProducer::connect(&config).await.unwrap();
        (cluster, producer)
    }

    fn message() -> KafkaRecord {
        KafkaRecord::bytes("t", "1")
    }

    #[tokio::test]
    async fn a_new_client_takes_over_after_a_fatal_error() {
        let (_cluster, producer) = refusing(1).await;
        let clone = producer.clone();
        producer.send(message()).await.unwrap_err();
        sleep(SHORTEST_LIFE).await;
        // Offset 0 shows that the message that failed is not sent again.
        assert_eq!(clone.send(message()).await.unwrap().offset, 0);
        assert_eq!(producer.send(message()).await.unwrap().offset, 1);
    }

    #[tokio::test]
    async fn a_cause_that_lasts_does_not_start_one_client_after_the_other() {
        let (_cluster, producer) = refusing(10_000).await;
        // Kept, so that no two have the same address.
        let mut clients = vec![producer.client()];
        let start = Instant::now();
        while start.elapsed() < SHORTEST_LIFE * 5 / 2 {
            // Also from a client that has failed already: the next one may be allowed to send.
            let error = producer.send(message()).await.unwrap_err();
            assert!(error.is_temporary(), "{error}");
            let client = producer.client();
            let address = client.client().native_ptr();
            if clients
                .iter()
                .all(|known| known.client().native_ptr() != address)
            {
                clients.push(client);
            }
            sleep(Duration::from_millis(1)).await;
        }
        assert!((2..=4).contains(&clients.len()), "{}", clients.len());
    }
}
