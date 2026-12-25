//! The connection that everything in Redis shares.

use std::time::Duration;

use redis::{AsyncCommands, ConnectionAddr, RedisResult};
use rustls::crypto::CryptoProvider;
use tokio::time::{Instant, timeout_at};

use crate::clients::providers::redis::{RedisConnection, RedisError, describe, is_unavailable};
use crate::config::RedisConfig;
use crate::runtime::{HealthCheck, retry};

/// How long `connect` keeps trying before it gives up.
const STARTUP_LIMIT: Duration = Duration::from_secs(8);
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(2);

/// A Redis client. Clones share one connection, which is reopened when it breaks.
#[derive(Clone)]
pub struct Redis {
    client: redis::Client,
    connection: RedisConnection,
}

impl Redis {
    /// Use a `redis` client the app built, for example one with its own certificates. Nothing
    /// is sent until the first command.
    pub fn from_client(client: redis::Client) -> Self {
        // rustls panics if it has to choose between two crypto providers, and other
        // dependencies bring a second one.
        if matches!(
            client.get_connection_info().addr(),
            ConnectionAddr::TcpTls { .. }
        ) && CryptoProvider::get_default().is_none()
        {
            // `ring` is the one the `redis` crate already uses. An error means that another
            // thread has just set one.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        Self {
            connection: RedisConnection::new(client.clone()),
            client,
        }
    }

    /// Connect to the configured URL. `rediss://` uses TLS and trusts the certificates of the
    /// operating system, or those in the file that `SSL_CERT_FILE` names.
    ///
    /// While Redis is unreachable or still loading its data, this retries for up to 8
    /// seconds and logs a warning each time. Other errors, such as a refused login, are
    /// returned at once.
    pub async fn connect(config: &RedisConfig) -> Result<Self, RedisError> {
        let client = Self::open(config)?;
        let deadline = Instant::now() + STARTUP_LIMIT;
        let contact = || async {
            let answer = timeout_at(deadline, client.first_contact()).await;
            answer.unwrap_or_else(|_| Err(client.not_connected("timed out".into(), true)))
        };
        let pauses = (FIRST_RETRY_DELAY, MAX_RETRY_DELAY);
        retry("redis", pauses, deadline, RedisError::is_temporary, contact).await?;
        tracing::info!(address = client.address(), "redis connected");
        Ok(client)
    }

    /// Like [`connect`](Self::connect), but a Redis that is not `required` and cannot be reached
    /// is only a warning. The first command that finds it then connects.
    pub(crate) async fn connect_if_required(
        config: &RedisConfig,
        required: bool,
    ) -> Result<Self, RedisError> {
        if required {
            return Self::connect(config).await;
        }
        let client = Self::open(config)?;
        match client.first_contact().await {
            Err(error) if error.is_temporary() => {
                tracing::warn!(%error, "redis is not reachable, starting without it");
            }
            answer => answer?,
        }
        Ok(client)
    }

    fn open(config: &RedisConfig) -> Result<Self, RedisError> {
        redis::Client::open(config.url.as_str())
            .map(Self::from_client)
            .map_err(|error| RedisError::InvalidConfig(describe(&error)))
    }

    /// Redis accepts connections while it loads its data, so wait for a real answer.
    async fn first_contact(&self) -> Result<(), RedisError> {
        let answer: RedisResult<()> = async {
            self.connection.open().await?;
            redis::cmd("PING").query_async(&mut self.connection()).await
        }
        .await;
        match answer {
            // The login works, even if it may not run `PING`.
            Err(error) if error.code() == Some("NOPERM") => Ok(()),
            Err(error) => Err(self.not_connected(describe(&error), is_unavailable(&error))),
            Ok(()) => Ok(()),
        }
    }

    fn not_connected(&self, message: String, temporary: bool) -> RedisError {
        RedisError::Connect {
            address: self.address(),
            message,
            temporary,
        }
    }

    /// The `redis` client, for connections of your own. They have no time limits.
    pub fn client(&self) -> &redis::Client {
        &self.client
    }

    /// The shared connection, for commands this client does not wrap.
    pub fn connection(&self) -> RedisConnection {
        self.connection.clone()
    }

    /// Where Redis is, without credentials.
    pub(super) fn address(&self) -> String {
        self.client.get_connection_info().addr().to_string()
    }

    /// Run `PING`.
    pub async fn ping(&self) -> Result<(), RedisError> {
        redis::cmd("PING")
            .query_async::<()>(&mut self.connection())
            .await
            .map_err(RedisError::command("ping"))
    }

    /// Get a string value, or `None` if the key does not exist.
    pub async fn get(&self, key: &str) -> Result<Option<String>, RedisError> {
        self.connection()
            .get(key)
            .await
            .map_err(RedisError::command("get"))
    }

    /// Set a string value with no expiry.
    pub async fn set(&self, key: &str, value: &str) -> Result<(), RedisError> {
        self.connection()
            .set(key, value)
            .await
            .map_err(RedisError::command("set"))
    }

    /// Set a string value that expires after `ttl`, in milliseconds and at least one.
    pub async fn set_ex(&self, key: &str, value: &str, ttl: Duration) -> Result<(), RedisError> {
        let millis = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1);
        self.connection()
            .pset_ex(key, value, millis)
            .await
            .map_err(RedisError::command("set_ex"))
    }

    /// Delete a key. Returns whether it existed.
    pub async fn delete(&self, key: &str) -> Result<bool, RedisError> {
        self.connection()
            .del(key)
            .await
            .map_err(RedisError::command("delete"))
    }

    /// Publish to a channel. Returns how many subscribers received the message.
    pub async fn publish(&self, channel: &str, payload: &str) -> Result<u64, RedisError> {
        self.connection()
            .publish(channel, payload)
            .await
            .map_err(RedisError::command("publish"))
    }

    /// A check named `redis` that runs [`ping`](Self::ping).
    pub fn health(&self) -> HealthCheck {
        let client = self.clone();
        HealthCheck::new("redis", move || {
            let client = client.clone();
            async move { client.ping().await }
        })
    }
}
