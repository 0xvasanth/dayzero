//! The cache as an app uses it: read, write, or compute a value once.

use std::{
    any::type_name,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};
use tokio::time::{Instant, sleep};

use crate::clients::cache::CacheError;
use crate::clients::cache::redis::{Entries, LOCK_LEASE, Look, connect_error};
use crate::clients::providers::redis::Redis;
use crate::config::{CacheConfig, CacheKind, Config};
use crate::error::describe_json;
use crate::runtime::{HealthCheck, backoff};
use crate::types::random_id;

/// How long `get_or_compute` leaves a cache alone that did not answer.
const PAUSE: Duration = Duration::from_secs(5);
/// How often to look whether another caller has finished computing: often at first, then less.
const FIRST_LOOK: Duration = Duration::from_millis(20);
const LONGEST_LOOK: Duration = Duration::from_millis(250);

/// Keeps values for a while. Clones share one connection.
///
/// A value can be of any type that `serde` can write and read. One that no longer fits the type
/// it is read as, for example after a release changed that type, counts as missing.
///
/// Every call ends within a second, also when the cache does not answer.
#[derive(Clone)]
pub struct Cache {
    entries: Entries,
    paused_until: Arc<Mutex<Option<Instant>>>,
}

impl Cache {
    /// Connect to the Redis in `section`, or else to the shared one in `config`.
    pub async fn connect(section: &CacheConfig, config: &Config) -> Result<Self, CacheError> {
        let CacheKind::Redis = section.provider;
        if section.key_prefix.is_empty() {
            return Err(CacheError::InvalidConfig(
                "`cache.key_prefix` is empty: give it the name of the app".into(),
            ));
        }
        let settings = section.redis.as_ref().or(config.redis.as_ref());
        let settings = settings.ok_or_else(|| {
            CacheError::InvalidConfig(
                "the cache is in Redis, but there is no `redis` section: add one with its `url`"
                    .into(),
            )
        })?;
        let redis = Redis::connect_if_required(settings, section.required).await;
        let redis = redis.map_err(connect_error)?;
        Ok(Self::new(redis, &section.key_prefix))
    }

    /// Use a connection that is already open. Every key starts with `{key_prefix:cache:`, so that
    /// apps can share one Redis.
    pub fn new(redis: Redis, key_prefix: impl Into<String>) -> Self {
        Self {
            entries: Entries::new(redis, key_prefix.into()),
            paused_until: Arc::default(),
        }
    }

    /// Get a value, or `None` if there is none.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, CacheError> {
        Ok(self.entries.get(key).await?.and_then(|text| read(&text)))
    }

    /// Keep a value for the time `ttl`, instead of the one that is there.
    pub async fn set<T: Serialize>(
        &self,
        key: &str,
        value: T,
        ttl: Duration,
    ) -> Result<(), CacheError> {
        let text = write(&value)?;
        drop(value); // So that the future is `Send` whatever `T` is.
        self.entries.set(key, &text, ttl).await
    }

    /// Delete a value. Returns whether there was one.
    ///
    /// If it is being computed at this moment, the result is not kept, because it may be older
    /// than the change that led to this call.
    pub async fn delete(&self, key: &str) -> Result<bool, CacheError> {
        self.entries.delete(key).await
    }

    /// Get a value, or compute it and keep it for the time `ttl`.
    ///
    /// When many callers want a missing value at once, in any copy of the app, one of them
    /// computes it and the others wait for the result. If that one fails, it returns its own
    /// error, and the next one tries. If its program dies or its request is cut off, another
    /// takes over after 5 seconds.
    ///
    /// The cache never makes this fail. While it is down, every caller computes the value for
    /// itself, so the source has to stand the full load for that time. That is logged as a
    /// warning, and the cache is asked again after 5 seconds.
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # async fn load_plan(id: i64) -> dayzero::Result<String> { Ok("free".into()) }
    /// # async fn example(cache: dayzero::cache::Cache, id: i64) -> dayzero::Result<()> {
    /// let plan = cache
    ///     .get_or_compute(&format!("plan:{id}"), Duration::from_secs(60), || load_plan(id))
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_or_compute<T, F, Fut, E>(
        &self,
        key: &str,
        ttl: Duration,
        compute: F,
    ) -> Result<T, E>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let token = random_id();
        match self.find_or_lock(key, &token).await {
            Ok(Some(value)) => Ok(value),
            Ok(None) => self.compute_and_keep(key, &token, ttl, compute()).await,
            Err(Skipped) => compute().await,
        }
    }

    /// The check for the health address, named `cache`: does Redis answer?
    pub fn health(&self) -> HealthCheck {
        let entries = self.entries.clone();
        HealthCheck::new("cache", move || {
            let entries = entries.clone();
            async move { entries.ping().await }
        })
    }

    /// Wait until there is a value, or return `None` once it is up to this caller to compute it.
    async fn find_or_lock<T: DeserializeOwned>(
        &self,
        key: &str,
        token: &str,
    ) -> Result<Option<T>, Skipped> {
        let mut looks = 0;
        loop {
            if self.is_paused() {
                return Err(Skipped);
            }
            match self.entries.look(key, token).await {
                Ok(Look::Found(text)) => {
                    if let Some(value) = read(&text) {
                        return Ok(Some(value));
                    }
                    // Out of the way, so that one caller can replace it.
                    self.entries
                        .discard(key, &text)
                        .await
                        .map_err(|error| self.skip(&error))?;
                }
                Ok(Look::Mine) => return Ok(None),
                Ok(Look::Theirs) => {
                    sleep(backoff(looks, FIRST_LOOK, LONGEST_LOOK)).await;
                    looks += 1;
                }
                Err(error) => return Err(self.skip(&error)),
            }
        }
    }

    async fn compute_and_keep<T: Serialize, E>(
        &self,
        key: &str,
        token: &str,
        ttl: Duration,
        compute: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let result = tokio::select! {
            result = compute => result,
            // Beside it, because a cache that does not answer may not hold it up.
            never = async {
                loop {
                    sleep(LOCK_LEASE / 3).await;
                    // If this fails, another caller computes the value as well.
                    let _ = self.entries.renew(key, token).await;
                }
            } => never,
        };
        let text = result.as_ref().ok().map(write);
        let kept = match text {
            Some(Ok(text)) => self.entries.keep(key, token, &text, ttl).await,
            Some(Err(error)) => {
                tracing::warn!(%error, "the computed value was not kept");
                self.entries.release(key, token).await
            }
            None => self.entries.release(key, token).await,
        };
        if let Err(error) = kept {
            self.skip(&error);
        }
        result
    }

    fn is_paused(&self) -> bool {
        let until = *self
            .paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        until.is_some_and(|until| until > Instant::now())
    }

    /// Go on without the cache. One that cannot be reached is not asked again for a while, or a
    /// page with ten cached values would wait for it ten times.
    fn skip(&self, error: &CacheError) -> Skipped {
        tracing::warn!(%error, "going on without the cache");
        if error.is_temporary() {
            let mut until = self
                .paused_until
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *until = Some(Instant::now() + PAUSE);
        }
        Skipped
    }
}

/// The cache could not help, so the caller goes on without it.
struct Skipped;

fn write<T: Serialize>(value: &T) -> Result<String, CacheError> {
    serde_json::to_string(value).map_err(|error| CacheError::Value(error.to_string()))
}

/// Read a stored value. One that does not fit counts as missing.
fn read<T: DeserializeOwned>(text: &[u8]) -> Option<T> {
    serde_json::from_slice(text)
        .map_err(|error| {
            tracing::warn!(
                expected = type_name::<T>(),
                reason = describe_json(&error),
                "a cached value does not fit its type and counts as missing"
            );
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Deserialize;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Plan {
        name: String,
        seats: Option<u32>,
    }

    /// What earlier releases stored. Never change one, only add to them.
    #[test]
    fn values_from_earlier_releases_can_still_be_read() {
        // 0.1
        let plan = read::<Plan>(br#"{"name":"free","seats":3}"#).unwrap();
        assert_eq!(
            plan,
            Plan {
                name: "free".into(),
                seats: Some(3)
            }
        );
        assert_eq!(read::<Vec<i64>>(b"[1,2]"), Some(vec![1, 2]));
        assert_eq!(
            read::<Option<i64>>(b"null"),
            Some(None),
            "a kept `None` is a value"
        );
    }

    #[test]
    fn a_value_is_written_as_plain_json() {
        let plan = Plan {
            name: "free".into(),
            seats: None,
        };
        assert_eq!(write(&plan).unwrap(), r#"{"name":"free","seats":null}"#);
    }

    #[test]
    fn what_does_not_fit_is_missing() {
        for text in [&b"{}"[..], b"7", b"not json", b"\xff\xfe", b""] {
            assert_eq!(read::<Plan>(text), None);
        }
    }

    #[test]
    fn what_json_cannot_hold_is_an_error() {
        let keys = BTreeMap::from([(vec![1], 1)]);
        assert!(matches!(write(&keys), Err(CacheError::Value(_))));
    }
}
