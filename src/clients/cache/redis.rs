//! The cached values in Redis, and who may compute a missing one.

use std::{sync::LazyLock, time::Duration};

use redis::{FromRedisValue, Script, ScriptInvocation, Value};

use crate::clients::cache::CacheError;
use crate::clients::providers::redis::{Redis, RedisError};

/// How long a page may be held up by the cache.
const TIME_LIMIT: Duration = Duration::from_secs(1);
/// How long somebody who computes a value may be silent before another caller takes over.
pub(super) const LOCK_LEASE: Duration = Duration::from_secs(5);
/// The longest time to live. Redis refuses one that ends beyond what its clock can hold.
const LONGEST_TTL: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

static SCRIPT: LazyLock<Script> = LazyLock::new(|| Script::new(include_str!("redis.lua")));

/// What a caller finds that wants a value.
pub(super) enum Look {
    Found(Vec<u8>),
    /// There is none, and this caller is the one to compute it.
    Mine,
    /// There is none, and another caller is computing it.
    Theirs,
}

/// The cached values in Redis. `redis.lua` describes the keys and what each action does.
#[derive(Clone)]
pub(super) struct Entries {
    redis: Redis,
    prefix: String,
}

impl Entries {
    pub(super) fn new(redis: Redis, prefix: String) -> Self {
        Self { redis, prefix }
    }

    pub(super) async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        self.run("get", self.action(key, "get")).await
    }

    pub(super) async fn set(&self, key: &str, text: &str, ttl: Duration) -> Result<(), CacheError> {
        let mut script = self.action(key, "set");
        script.arg(text).arg(millis(ttl));
        self.run("set", script).await
    }

    pub(super) async fn delete(&self, key: &str) -> Result<bool, CacheError> {
        self.run("delete", self.action(key, "delete")).await
    }

    /// Delete the value if it is still this one.
    pub(super) async fn discard(&self, key: &str, text: &[u8]) -> Result<(), CacheError> {
        let mut script = self.action(key, "discard");
        script.arg(text);
        self.run("delete", script).await
    }

    pub(super) async fn look(&self, key: &str, token: &str) -> Result<Look, CacheError> {
        let mut script = self.action(key, "look");
        script.arg(token).arg(millis(LOCK_LEASE));
        Ok(match self.run("get", script).await? {
            Value::BulkString(text) => Look::Found(text),
            Value::Int(1) => Look::Mine,
            _ => Look::Theirs,
        })
    }

    pub(super) async fn renew(&self, key: &str, token: &str) -> Result<(), CacheError> {
        let mut script = self.action(key, "renew");
        script.arg(token).arg(millis(LOCK_LEASE));
        self.run("renew", script).await
    }

    pub(super) async fn keep(
        &self,
        key: &str,
        token: &str,
        text: &str,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let mut script = self.action(key, "keep");
        script.arg(token).arg(text).arg(millis(ttl));
        self.run("set", script).await
    }

    pub(super) async fn release(&self, key: &str, token: &str) -> Result<(), CacheError> {
        let mut script = self.action(key, "release");
        script.arg(token);
        self.run("release", script).await
    }

    pub(super) async fn ping(&self) -> Result<(), CacheError> {
        self.redis.ping().await.map_err(connect_error)
    }

    /// The keys of one value, in the order of `redis.lua`.
    ///
    /// The braces keep both on one node of a Redis cluster, which goes by what stands between the
    /// first `{` and the first `}`. If `key` has a `}` itself, that part ends there, in both keys
    /// at the same place.
    fn keys(&self, key: &str) -> [String; 2] {
        ["value", "lock"].map(|part| format!("{{{}:cache:{key}}}:{part}", self.prefix))
    }

    /// Prepare one of the actions in `redis.lua`.
    fn action(&self, key: &str, action: &str) -> ScriptInvocation<'static> {
        let mut script = SCRIPT.prepare_invoke();
        for key in self.keys(key) {
            script.key(key);
        }
        script.arg(action);
        script
    }

    async fn run<T>(
        &self,
        operation: &'static str,
        script: ScriptInvocation<'static>,
    ) -> Result<T, CacheError>
    where
        T: FromRedisValue + Send + 'static,
    {
        let answer = self.redis.run_script(operation, script, TIME_LIMIT).await;
        answer.map_err(|error| match error {
            RedisError::Command {
                operation,
                message,
                temporary: false,
            } => CacheError::Failed { operation, message },
            RedisError::Command { message, .. } => CacheError::Unavailable(message),
            error => connect_error(error),
        })
    }
}

pub(super) fn connect_error(error: RedisError) -> CacheError {
    match error {
        RedisError::InvalidConfig(reason) => CacheError::InvalidConfig(reason),
        error if error.is_temporary() => CacheError::Unavailable(error.to_string()),
        error => CacheError::Failed {
            operation: "connect",
            message: error.to_string(),
        },
    }
}

/// Redis refuses a time to live of zero, so it becomes the shortest one possible.
fn millis(time: Duration) -> u64 {
    (time.min(LONGEST_TTL).as_millis() as u64).max(1)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::clients::providers::redis::slot::slot;

    /// Or a Redis in cluster mode refuses every script. The keys come from the app, and braces mean
    /// something there.
    #[tokio::test]
    async fn a_cluster_keeps_a_value_and_its_lock_together() {
        let client = ::redis::Client::open("redis://127.0.0.1:1").unwrap();
        let redis = Redis::from_client(client);
        let mut all = HashSet::new();
        for prefix in ["notes", "", "{shop}", "a{}b"] {
            let entries = Entries::new(redis.clone(), prefix.into());
            for key in [
                "plan:7",
                "",
                "{eu}:7",
                "plan:{eu}:7",
                "{}",
                "}",
                "{",
                "}{",
                "a}b{c}",
                "a}:lock",
                "a",
                "a}:value",
            ] {
                let keys = entries.keys(key);
                assert_eq!(slot(&keys[0]), slot(&keys[1]), "{keys:?}");
                all.extend(keys);
            }
        }
        assert_eq!(all.len(), 4 * 12 * 2, "two values share a key");
    }
}
