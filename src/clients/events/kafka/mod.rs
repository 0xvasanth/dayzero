//! Kafka producer and consumer, on librdkafka.
//!
//! - [`KafkaProducer`] sends JSON or bytes, and returns where each message was written.
//! - [`KafkaConsumer`] handles messages with retries, dead letters and graceful shutdown,
//!   or gives them out as a stream.
//!
//! The settings are in [`KafkaConfig`](crate::config::KafkaConfig), the `kafka` section.
//!
//! An app starts its consumers itself, in a function that it hands to `App::on_start`.
//! [`Shutdown::spawn`](crate::runtime::Shutdown::spawn) lets the stop of the app wait for
//! them:
//!
//! ```no_run
//! use dayzero::App;
//! use dayzero::config::Config;
//! use dayzero::kafka::{KafkaConsumer, KafkaMessage, KafkaProducer, KafkaRecord};
//! use dayzero::runtime::Shutdown;
//!
//! #[derive(serde::Deserialize)]
//! struct Order {
//!     id: u64,
//! }
//!
//! async fn start(
//!     config: Config,
//!     producer: KafkaProducer,
//!     shutdown: Shutdown,
//! ) -> dayzero::Result<()> {
//!     // The app does not start without this section, because the producer needs it too.
//!     let kafka = config.kafka.unwrap_or_default();
//!     let consumer = KafkaConsumer::connect(&kafka, &["orders"]).await?;
//!     shutdown.spawn("orders", move |shutdown| async move {
//!         // Each message gets its own clone of the clients it needs.
//!         let handler = move |order: KafkaMessage<Order>| bill(producer.clone(), order);
//!         if let Err(error) = consumer.run(&shutdown, handler).await {
//!             // Nobody handles orders any more, so let the app be started again.
//!             tracing::error!(%error, "orders are no longer handled");
//!             shutdown.trigger();
//!         }
//!     });
//!     Ok(())
//! }
//!
//! async fn bill(producer: KafkaProducer, order: KafkaMessage<Order>) -> dayzero::Result<()> {
//!     let bill = KafkaRecord::json("bills", &order.payload.id)?;
//!     producer.send(bill).await?;
//!     Ok(())
//! }
//!
//! let app = App::new("billing").on_start(start);
//! ```

mod blocking;
mod check;
mod closer;
mod consumer;
mod context;
mod error;
mod message;
mod offsets;
mod producer;
mod run;
mod security;
mod settings;
mod stream;

pub use consumer::KafkaConsumer;
pub use context::KafkaContext;
pub use error::KafkaError;
pub use message::{KafkaMessage, KafkaPosition, KafkaRecord};
pub use producer::KafkaProducer;

// The retries work as they do for jobs. The files of this module take these from here.
use crate::error::describe_json;
use crate::runtime::attempt::{RetryDelays, attempt, until};
