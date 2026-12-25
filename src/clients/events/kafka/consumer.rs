//! Receiving messages.

use std::{fmt::Display, future::Future, sync::Arc, time::Duration};

use futures::FutureExt;
use rdkafka::consumer::{Consumer, StreamConsumer};
use serde::de::DeserializeOwned;

use super::{
    KafkaContext, KafkaError, KafkaMessage, attempt,
    check::{self, HEALTH_TIMEOUT},
    closer::Closer,
    message::RawMessage,
    run::{self, Handle},
    settings,
};
use crate::config::KafkaConfig;
use crate::runtime::{HealthCheck, Shutdown, panic};

pub(super) type Client = StreamConsumer<KafkaContext>;

/// Receives messages as a member of a consumer group.
///
/// [`run`](Self::run) handles messages with retries, dead letters and graceful shutdown.
/// [`messages`](Self::messages) and [`raw_messages`](Self::raw_messages) are for anything
/// that does not fit it, such as batches.
///
/// ```no_run
/// use dayzero::config::KafkaConfig;
/// use dayzero::kafka::{KafkaConsumer, KafkaMessage};
///
/// #[derive(serde::Deserialize)]
/// struct Order {
///     id: u64,
/// }
///
/// # async fn example(shutdown: dayzero::runtime::Shutdown) -> Result<(), dayzero::kafka::KafkaError> {
/// let config = KafkaConfig { group_id: "billing".into(), ..Default::default() };
/// KafkaConsumer::connect(&config, &["orders"])
///     .await?
///     .run(&shutdown, |message: KafkaMessage<Order>| async move {
///         println!("order {} from {}", message.payload.id, message.position);
///         Ok::<_, std::io::Error>(())
///     })
///     .await
/// # }
/// ```
pub struct KafkaConsumer {
    pub(super) client: Arc<Client>,
    /// Declared after `client`, so dropped after it.
    pub(super) closer: Closer,
    pub(super) config: KafkaConfig,
}

impl KafkaConsumer {
    /// Create a consumer, ask for up to `connect_timeout_secs` whether a broker answers, and
    /// subscribe to `topics`. A topic that does not exist yet is picked up once it does.
    ///
    /// If no broker answers, this is an error when the settings say `required`. Otherwise a
    /// warning is logged, and messages arrive once a broker is there. Settings that cannot
    /// work are always an error.
    pub async fn connect(config: &KafkaConfig, topics: &[&str]) -> Result<Self, KafkaError> {
        if topics.is_empty() || topics.iter().any(|topic| topic.trim().is_empty()) {
            return Err(KafkaError::invalid(
                "topics needs at least one name and no blank ones",
            ));
        }
        let client: Client = settings::consumer(config)?
            .create_with_context(KafkaContext::new())
            .map_err(KafkaError::create)?;
        let client = Arc::new(client);
        // Before the first `await`, so that a failed or cancelled `connect` closes it too.
        let closer = Closer::new(&client);

        let (checked, topic) = (Arc::clone(&client), topics[0].to_owned());
        let fetch = move |limit| checked.fetch_metadata(Some(&topic), limit);
        tokio::select! {
            result = check::at_start(client.context(), config, fetch) => result?,
            // The client reports problems only while something receives. There is no
            // subscription yet, so no message can arrive.
            () = async { loop { let _ = client.recv().await; } } => {}
        }

        client
            .subscribe(topics)
            .map_err(|error| KafkaError::consume(&error))?;
        tracing::info!(
            group_id = config.group_id,
            ?topics,
            "kafka consumer subscribed"
        );
        Ok(Self {
            client,
            closer,
            config: config.clone(),
        })
    }

    /// The client of the library `rdkafka`, for anything this type does not cover.
    pub fn client(&self) -> &StreamConsumer<KafkaContext> {
        &self.client
    }

    /// Handle messages with a JSON payload until shutdown begins.
    ///
    /// - The offset is committed after the handler returns `Ok`. A message can still be
    ///   delivered more than once, so handlers must be idempotent.
    /// - An error or a panic is a failure. The message is tried again after a pause, up to
    ///   `tries` times in all, while later messages of its partition wait.
    /// - After the last failure, or at once if the payload does not decode, the message is
    ///   sent to the dead-letter topic with its key, payload and headers. Added headers say
    ///   why and where it came from: `dead-letter-reason`, `-group`, `-topic`,
    ///   `-partition`, `-offset`, `-timestamp` (milliseconds) and `-deliveries`. The
    ///   reason holds the handler's error text. Until a broker confirms the dead letter,
    ///   it is sent again and the partition waits; no message is skipped.
    /// - A dead letter that is too large for its topic is sent without key and payload, and
    ///   with the added headers only. The message itself stays in its own topic for as long as
    ///   that keeps it.
    /// - Messages of one partition are handled in order, one at a time. Up to `concurrency`
    ///   partitions are handled at the same time.
    /// - A partition that moves to another consumer is given up once its current message is
    ///   done, for which it has `grace_period`. A handler that is still running then, or
    ///   whose partition was lost without notice, is stopped at its next `await`.
    /// - On shutdown no more messages are started, and those in progress have
    ///   `grace_period` to finish. Handlers still running then are stopped, and their
    ///   messages are delivered again.
    ///
    /// While the brokers are unreachable this keeps trying. It returns an error only if the
    /// consumer cannot go on.
    pub async fn run<T, F, Fut, E>(self, shutdown: &Shutdown, handler: F) -> Result<(), KafkaError>
    where
        T: DeserializeOwned + Send + 'static,
        F: Fn(KafkaMessage<T>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display + 'static,
    {
        run::run(self, shutdown, handle(RawMessage::json, handler)).await
    }

    /// [`run`](Self::run) for payloads that are not JSON.
    pub async fn run_raw<F, Fut, E>(self, shutdown: &Shutdown, handler: F) -> Result<(), KafkaError>
    where
        F: Fn(KafkaMessage<Option<Vec<u8>>>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display + 'static,
    {
        let copy = |message: &RawMessage| Ok(message.payload.clone());
        run::run(self, shutdown, handle(copy, handler)).await
    }

    /// A check named `kafka` that a broker answers. It fails once the consumer is gone.
    pub fn health(&self) -> HealthCheck {
        let client = Arc::downgrade(&self.client);
        HealthCheck::new("kafka", move || {
            let client = client.upgrade();
            async move {
                let Some(client) = client else {
                    return Err(KafkaError::Consume {
                        message: "the consumer has stopped".into(),
                        temporary: false,
                    });
                };
                let context = client.context().as_ref().clone();
                let fetch = move |limit| {
                    let topics = client.subscription()?;
                    let topics = topics.elements();
                    client.fetch_metadata(topics.first().map(|topic| topic.topic()), limit)
                };
                check::check(&context, "the brokers", HEALTH_TIMEOUT, fetch).await
            }
        })
        .with_timeout(HEALTH_TIMEOUT + Duration::from_millis(500))
    }
}

/// Hide what a handler takes and returns, so that there is one loop for all of them.
fn handle<T, F, Fut, E>(decode: fn(&RawMessage) -> Result<T, String>, handler: F) -> Handle
where
    T: Send + 'static,
    F: Fn(KafkaMessage<T>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Display + 'static,
{
    let handler = Arc::new(handler);
    Box::new(move |message| {
        // Decoding runs code of the app as well.
        let input = message.copy_with(panic::catch_now(|| decode(message))??);
        let handler = Arc::clone(&handler);
        Ok(async move {
            let position = input.position.clone();
            let id = format!("{}@{}", position.partition, position.offset);
            attempt(&handler, input, &position.topic, &id).await
        }
        .boxed())
    })
}
