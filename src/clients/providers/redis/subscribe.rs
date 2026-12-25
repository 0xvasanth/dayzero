//! Messages that Redis passes on to everybody who listens.

use std::time::Duration;

use futures::{Stream, StreamExt};
use tokio::time::{sleep, timeout};

use crate::clients::providers::redis::connection::{CONNECT_TIMEOUT, RESPONSE_TIMEOUT};
use crate::clients::providers::redis::{Redis, RedisError, describe, is_unavailable};

/// How often to check that a subscription is still connected.
const SUBSCRIPTION_CHECK_INTERVAL: Duration = Duration::from_secs(10);

impl Redis {
    /// Subscribe to a channel on a dedicated connection. The subscription is active once
    /// this returns. Payloads that are not UTF-8 are skipped.
    ///
    /// The stream ends when the connection is lost, so subscribe again when it does. The
    /// connection is checked every 10 seconds, so a silent loss is noticed too. Messages
    /// published in between are missed.
    pub async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<impl Stream<Item = String> + Send + Unpin + use<>, RedisError> {
        let connect_error = |message, temporary| RedisError::Connect {
            address: self.address(),
            message,
            temporary,
        };
        let subscribe = async {
            let pubsub = self
                .client()
                .get_async_pubsub()
                .await
                .map_err(|error| connect_error(describe(&error), is_unavailable(&error)))?;
            let (mut commands, messages) = pubsub.split();
            commands
                .subscribe(channel)
                .await
                .map_err(RedisError::command("subscribe"))?;
            Ok((commands, messages))
        };
        let (mut commands, messages) = timeout(CONNECT_TIMEOUT, subscribe)
            .await
            .unwrap_or_else(|_| Err(connect_error("timed out".into(), true)))?;

        let channel = channel.to_string();
        let lost = async move {
            loop {
                sleep(SUBSCRIPTION_CHECK_INTERVAL).await;
                // Subscribing again changes nothing and Redis answers it. A login may be
                // allowed to do this and not to send a ping.
                let check = timeout(RESPONSE_TIMEOUT, commands.subscribe(&channel)).await;
                if !matches!(check, Ok(Ok(()))) {
                    tracing::warn!("redis subscription lost its connection");
                    return;
                }
            }
        };
        Ok(Box::pin(
            messages
                .filter_map(|message| async move { message.get_payload::<String>().ok() })
                .take_until(lost),
        ))
    }
}
