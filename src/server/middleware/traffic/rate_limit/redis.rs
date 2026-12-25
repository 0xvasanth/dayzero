//! Counts in Redis, which all copies of the app share.

use std::sync::LazyLock;

use async_trait::async_trait;
use redis::Script;

use crate::Result;
use crate::clients::Clients;
use crate::server::middleware::traffic::StoreError;
use crate::server::middleware::traffic::rate_limit::{RateLimit, Status, Store};
use crate::server::middleware::traffic::redis::Shared;

static TAKE: LazyLock<Script> = LazyLock::new(|| Script::new(include_str!("redis.lua")));

/// Uses the clock of the Redis server. Keys expire by themselves.
///
/// Counts are lost if Redis evicts keys, so give it enough memory or a `volatile-*` policy.
pub(super) struct OnRedis(Shared);

impl OnRedis {
    pub fn new(clients: &Clients) -> Result<Option<Self>> {
        Ok(Shared::new(clients, "ratelimit")?.map(Self))
    }
}

#[async_trait]
impl Store for OnRedis {
    async fn take(&self, key: &str, limit: &RateLimit) -> Result<Status, StoreError> {
        let args = [limit.interval(), limit.window()];
        let args = args.map(|arg| arg.to_string().into_bytes()).to_vec();
        let (allowed, backlog) = self.0.run(&TAKE, key, args).await?;
        Ok(limit.status(allowed, backlog))
    }
}
