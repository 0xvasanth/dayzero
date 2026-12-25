//! Small programs that Redis runs for the layers, each on one key.

use std::time::Duration;

use redis::{FromRedisValue, Script};

use crate::clients::Clients;
use crate::config::Config;
use crate::server::middleware::traffic::{Redis, StoreError};
use crate::{Error, Result};

/// A request should not wait long for these.
const TIMEOUT: Duration = Duration::from_secs(1);

/// The app's Redis, and what its keys start with.
#[derive(Clone)]
pub(super) struct Shared {
    redis: Redis,
    prefix: String,
}

impl Shared {
    /// `kind` separates the keys of the layers from each other. `None` if the app has no Redis.
    ///
    /// Fails without a prefix: another app on the same Redis would then have the same keys.
    pub fn new(clients: &Clients, kind: &str) -> Result<Option<Self>> {
        let Some(redis) = clients.try_get::<Redis>() else {
            return Ok(None);
        };
        let config = clients.try_get::<Config>().unwrap_or_default();
        let app = config.server.key_prefix;
        if app.is_empty() {
            let text = "`server.key_prefix` is empty: give it the name of the app";
            return Err(Error::start(text));
        }
        let prefix = format!("{app}:{kind}");
        Ok(Some(Self { redis, prefix }))
    }

    pub async fn run<T>(
        &self,
        script: &'static Script,
        key: &str,
        args: Vec<Vec<u8>>,
    ) -> Result<T, StoreError>
    where
        T: FromRedisValue + Send + 'static,
    {
        let mut call = script.prepare_invoke();
        call.key(format!("{}:{key}", self.prefix));
        for arg in args {
            call.arg(arg);
        }
        let answer = self.redis.run_script("script", call, TIMEOUT).await;
        answer.map_err(|error| StoreError(error.to_string()))
    }
}
