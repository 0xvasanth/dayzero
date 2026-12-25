//! `Cache` on a real Redis.
#![cfg(feature = "redis")]

#[path = "support/clients/mod.rs"]
mod common;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use common::{Logs, Proxy};
use dayzero::cache::{Cache, CacheError};
use dayzero::config::{CacheConfig, CacheKind, Config, RedisConfig};
use dayzero::redis::Redis;
use serde::{Deserialize, Serialize};
use tokio::time::{sleep, timeout};

const MINUTE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Plan {
    name: String,
    seats: u32,
}

fn plan() -> Plan {
    Plan {
        name: "zażółć".into(),
        seats: 3,
    }
}

async fn redis() -> Option<Redis> {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return None;
    }
    Some(
        Redis::connect(&RedisConfig {
            url,
            ..Default::default()
        })
        .await
        .expect("connect"),
    )
}

async fn cache() -> Option<Cache> {
    Some(Cache::new(redis().await?, common::unique("test")))
}

/// A cache behind a proxy that can act out an outage.
async fn cache_behind_proxy() -> Option<(Cache, Proxy)> {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return None;
    }
    let proxy = Proxy::to(common::host_port(&url)).await;
    let url = format!("redis://{}", proxy.address);
    let redis = Redis::connect(&RedisConfig {
        url,
        ..Default::default()
    })
    .await
    .unwrap();
    Some((Cache::new(redis, common::unique("test")), proxy))
}

/// Compute a value and count how often.
async fn count(calls: &AtomicU32) -> Result<u32, String> {
    Ok(calls.fetch_add(1, Ordering::SeqCst) + 1)
}

#[tokio::test]
async fn values_are_kept_until_they_expire_or_are_deleted() {
    let Some(cache) = cache().await else { return };
    assert_eq!(cache.get::<Plan>("a").await.unwrap(), None);
    cache.set("a", plan(), MINUTE).await.unwrap();
    assert_eq!(cache.get("a").await.unwrap(), Some(plan()));
    assert!(cache.delete("a").await.unwrap());
    assert_eq!(cache.get::<Plan>("a").await.unwrap(), None);
    assert!(!cache.delete("a").await.unwrap());

    let short = Duration::from_millis(300);
    cache.set("b", 1, short).await.unwrap();
    sleep(short * 2).await;
    assert_eq!(cache.get::<u32>("b").await.unwrap(), None);

    // Redis itself refuses both.
    cache.set("c", 1, Duration::MAX).await.unwrap();
    assert_eq!(cache.get("c").await.unwrap(), Some(1));
    cache.set("c", 1, Duration::ZERO).await.unwrap();
    sleep(Duration::from_millis(20)).await;
    assert_eq!(cache.get::<u32>("c").await.unwrap(), None);
}

/// The place where a value stands is part of what 1.0 promises.
#[tokio::test]
async fn apps_that_share_a_redis_do_not_see_each_others_values() {
    let Some(redis) = redis().await else { return };
    let prefix = common::unique("notes");
    let mine = Cache::new(redis.clone(), &prefix);
    let theirs = Cache::new(redis.clone(), common::unique("other"));
    mine.set("a", 1, MINUTE).await.unwrap();
    assert_eq!(theirs.get::<u32>("a").await.unwrap(), None);
    let stored = redis.get(&format!("{{{prefix}:cache:a}}:value")).await;
    let stored = stored.unwrap();
    assert_eq!(stored.as_deref(), Some("1"));
}

#[tokio::test]
async fn a_value_that_no_longer_fits_is_replaced_and_logged_without_quoting_it() {
    let (logs, _guard) = Logs::capture();
    let Some(cache) = cache().await else { return };
    cache.set("secret-key", "hunter2", MINUTE).await.unwrap();
    assert_eq!(cache.get::<Plan>("secret-key").await.unwrap(), None);

    let compute = || async { Ok::<_, String>(plan()) };
    let found = cache.get_or_compute("secret-key", MINUTE, compute).await;
    assert_eq!(found, Ok(plan()));
    assert_eq!(cache.get("secret-key").await.unwrap(), Some(plan()));

    let logs = logs.text();
    assert!(logs.contains("does not fit its type"), "{logs}");
    assert!(
        !logs.contains("hunter2") && !logs.contains("secret-key"),
        "{logs}"
    );
}

#[tokio::test]
async fn only_one_of_many_callers_computes() {
    let Some(redis) = redis().await else { return };
    let prefix = common::unique("test");
    let calls = Arc::new(AtomicU32::new(0));
    // Each with a cache of its own, as in several copies of the app.
    let callers = (0..30).map(|_| {
        let cache = Cache::new(redis.clone(), &prefix);
        let calls = Arc::clone(&calls);
        tokio::spawn(async move {
            let compute = || async {
                sleep(Duration::from_millis(300)).await;
                count(&calls).await
            };
            cache.get_or_compute("a", MINUTE, compute).await
        })
    });
    for caller in callers.collect::<Vec<_>>() {
        assert_eq!(caller.await.unwrap(), Ok(1));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// A release that changes the type of a popular value must not send every caller to the source.
#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_no_longer_fits_is_computed_by_one_caller() {
    let prefix = common::unique("test");
    let mut copies = Vec::new();
    // The calls of one copy share a connection, and so arrive one after the other.
    for _ in 0..20 {
        let Some(redis) = redis().await else { return };
        copies.push(Cache::new(redis, &prefix));
    }
    for round in 0..5 {
        let key = format!("plan-{round}");
        copies[0].set(&key, "old", MINUTE).await.unwrap();
        let calls = Arc::new(AtomicU32::new(0));
        let callers = (0..200).map(|n| {
            let (cache, calls, key) = (copies[n % 20].clone(), Arc::clone(&calls), key.clone());
            tokio::spawn(async move {
                let compute = || async {
                    sleep(Duration::from_millis(300)).await;
                    count(&calls).await
                };
                cache.get_or_compute(&key, MINUTE, compute).await
            })
        });
        for found in futures::future::join_all(callers).await {
            assert_eq!(found.unwrap(), Ok(1), "round {round}");
        }
    }
}

/// Longer than the lock lasts without being renewed.
#[tokio::test]
async fn a_slow_computation_is_not_started_twice() {
    let Some(cache) = cache().await else { return };
    let calls = AtomicU32::new(0);
    let compute = || async {
        sleep(Duration::from_secs(8)).await;
        count(&calls).await
    };
    let first = cache.get_or_compute("a", MINUTE, compute);
    let second = cache.get_or_compute("a", MINUTE, compute);
    assert_eq!(tokio::join!(first, second), (Ok(1), Ok(1)));
}

/// The lock is renewed while the value is computed. That may not take any time from it.
#[tokio::test]
async fn a_cache_that_goes_silent_does_not_hold_up_a_computation() {
    let Some((cache, proxy)) = cache_behind_proxy().await else {
        return;
    };
    let compute = || async {
        proxy.set_silent(true);
        let mut longest = Duration::ZERO;
        // Past the first renewal, which waits a second for its answer.
        for _ in 0..60 {
            let before = Instant::now();
            sleep(Duration::from_millis(50)).await;
            longest = longest.max(before.elapsed());
        }
        Ok::<_, String>(longest)
    };
    let longest = cache.get_or_compute("a", MINUTE, compute).await.unwrap();
    assert!(
        longest < Duration::from_millis(700),
        "stood for {longest:?}"
    );
}

/// The first caller goes on renewing a lock that the change took away, and another one has now.
#[tokio::test]
async fn a_lost_lock_is_not_won_back_by_renewing_it() {
    let Some(cache) = cache().await else { return };
    let compute = |value: &'static str| async move {
        sleep(Duration::from_millis(2500)).await;
        Ok::<_, String>(value.to_owned())
    };
    let before = cache.get_or_compute("a", MINUTE, || compute("old"));
    let after = async {
        sleep(Duration::from_millis(500)).await;
        cache.delete("a").await.unwrap();
        cache.get_or_compute("a", MINUTE, || compute("new")).await
    };
    let (before, after) = tokio::join!(before, after);
    assert_eq!(
        (before.unwrap(), after.unwrap()),
        ("old".into(), "new".into())
    );
    assert_eq!(cache.get("a").await.unwrap(), Some("new".to_owned()));
}

#[tokio::test]
async fn a_failure_is_returned_and_the_next_caller_tries_at_once() {
    let Some(cache) = cache().await else { return };
    let failing = || async { Err::<u32, _>("down") };
    let found = cache.get_or_compute("a", MINUTE, failing).await;
    assert_eq!(found, Err("down"));

    let started = Instant::now();
    let good = || async { Ok::<_, &str>(7) };
    assert_eq!(cache.get_or_compute("a", MINUTE, good).await, Ok(7));
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(4),
        "waited for the lock: {took:?}"
    );
}

/// As when the browser goes away and the request is dropped.
#[tokio::test]
async fn another_caller_takes_over_from_one_that_vanished() {
    let Some(cache) = cache().await else { return };
    let never = std::future::pending::<Result<u32, String>>;
    let vanished = cache.get_or_compute("a", MINUTE, never);
    let vanished = timeout(Duration::from_millis(500), vanished).await;
    assert!(vanished.is_err());

    let good = || async { Ok::<_, String>(7) };
    let taken_over = cache.get_or_compute("a", MINUTE, good);
    let taken_over = timeout(Duration::from_secs(20), taken_over).await;
    assert_eq!(taken_over.expect("still waiting"), Ok(7));
}

/// The old value was read before the change that led to the delete, or to the new value.
#[tokio::test]
async fn what_was_computed_before_a_change_is_not_kept() {
    let Some(cache) = cache().await else { return };
    let deleted = || async {
        cache.delete("a").await.unwrap();
        Ok::<_, String>("old".to_owned())
    };
    let found = cache.get_or_compute("a", MINUTE, deleted).await;
    assert_eq!(found.unwrap(), "old");
    assert_eq!(cache.get::<String>("a").await.unwrap(), None);

    let replaced = || async {
        cache.set("a", "new", MINUTE).await.unwrap();
        Ok::<_, String>("old".to_owned())
    };
    let found = cache.get_or_compute("a", MINUTE, replaced).await;
    assert_eq!(found.unwrap(), "old");
    assert_eq!(cache.get("a").await.unwrap(), Some("new".to_owned()));
}

#[tokio::test]
async fn a_cache_that_is_down_does_not_take_a_page_down() {
    let Some((cache, mut proxy)) = cache_behind_proxy().await else {
        return;
    };
    let (logs, _guard) = Logs::capture();
    let calls = AtomicU32::new(0);
    let page = async || {
        for _ in 0..20 {
            let value = cache.get_or_compute("a", MINUTE, || count(&calls)).await;
            value.expect("the cache made the page fail");
        }
    };

    proxy.set_silent(true);
    let started = Instant::now();
    page().await;
    // One second for the first value, and nothing for the others.
    let took = started.elapsed();
    assert!(took < Duration::from_secs(10), "took {took:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 20);
    let warnings = logs.text().matches("going on without the cache").count();
    assert!((1..=2).contains(&warnings), "{warnings} warnings");

    let error = cache.get::<u32>("a").await.unwrap_err();
    assert!(matches!(error, CacheError::Unavailable(_)), "{error:?}");
    assert_eq!(dayzero::Error::from(error).status, 503);

    // Once it is back, it is used again.
    proxy.cut();
    sleep(Duration::from_secs(6)).await;
    proxy.restore().await;
    calls.store(0, Ordering::SeqCst);
    page().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// It goes away while the value is being computed.
#[tokio::test]
async fn a_computed_value_is_returned_even_if_it_cannot_be_kept() {
    let Some((cache, proxy)) = cache_behind_proxy().await else {
        return;
    };
    let compute = || async {
        proxy.cut();
        Ok::<_, String>(7)
    };
    assert_eq!(cache.get_or_compute("a", MINUTE, compute).await, Ok(7));
    assert!(common::run_check(cache.health()).await.1.is_some());
}

#[tokio::test]
async fn the_settings_say_where_the_cache_is() {
    let dead = Config {
        redis: Some(RedisConfig {
            url: "redis://127.0.0.1:1".into(),
            ..Default::default()
        }),
        ..Config::default()
    };
    let mut section = CacheConfig::new(CacheKind::Redis);
    let error = Cache::connect(&section, &dead).await.err().unwrap();
    assert!(error.to_string().contains("`cache.key_prefix`"), "{error}");

    section.key_prefix = common::unique("test");
    let error = Cache::connect(&section, &Config::default()).await;
    let error = error.err().unwrap();
    assert!(error.to_string().contains("`redis`"), "{error}");

    // Not required: the app starts without it.
    section.required = false;
    let cache = Cache::connect(&section, &dead).await.unwrap();
    assert!(cache.get::<u32>("a").await.unwrap_err().is_temporary());

    // The section's own Redis wins over the shared one.
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    section.required = true;
    section.redis = Some(RedisConfig {
        url,
        ..Default::default()
    });
    let cache = Cache::connect(&section, &dead).await.unwrap();
    assert_eq!(
        common::run_check(cache.health()).await,
        ("cache".into(), None)
    );
}
