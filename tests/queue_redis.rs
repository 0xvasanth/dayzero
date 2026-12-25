//! `RedisQueue` against the rules that every queue keeps, on a real Redis.
#![cfg(feature = "redis")]

#[path = "support/clients/mod.rs"]
mod common;

use std::{panic::AssertUnwindSafe, sync::Arc, time::Duration};

use common::{
    Logs, Proxy,
    contract::{Backend, JOB},
};
use dayzero::config::{Config, QueueConfig, QueueKind, RedisConfig};
use dayzero::queue::{Queue, QueueError, QueueProvider, RedisQueue};
use dayzero::redis::Redis;
use futures::FutureExt;

const LEASE: Duration = Duration::from_secs(60);

async fn client() -> Option<Redis> {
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

async fn queue() -> Option<(RedisQueue, Redis, String)> {
    let (client, key_prefix) = (client().await?, common::unique("test"));
    let queue = RedisQueue::new(client.clone(), &key_prefix);
    Some((queue, client, key_prefix))
}

async fn backend() -> Option<Backend> {
    let (queue, _, key_prefix) = queue().await?;
    let other = RedisQueue::new(client().await?, key_prefix);
    Some(Backend::new(
        Arc::new(queue),
        Arc::new(other),
        Duration::from_secs(1),
    ))
}

common::contract::contract_tests!(super::backend);

/// Every key of a queue, whatever it is called.
async fn keys(client: &Redis, key_prefix: &str) -> Vec<String> {
    redis::cmd("KEYS")
        .arg(format!("*{key_prefix}*"))
        .query_async(&mut client.connection())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_job_that_is_due_is_found_behind_many_that_run() {
    let Some((queue, ..)) = queue().await else {
        return;
    };
    for n in 0..1100 {
        queue.send(JOB, &n.to_string(), "work").await.unwrap();
    }
    // One call hands out 1000 at most, however many are asked for.
    let mut leased = Vec::new();
    while leased.len() < 1100 {
        let more = queue.receive(JOB, usize::MAX, Duration::ZERO, LEASE).await;
        let more = more.unwrap();
        assert!((1..=1000).contains(&more.len()));
        leased.extend(more);
    }
    let last = leased.last().unwrap();
    queue.extend(JOB, last, Duration::ZERO).await.unwrap();

    let again = queue.receive(JOB, 1, Duration::ZERO, LEASE).await.unwrap();
    assert_eq!(again.len(), 1, "hidden by the jobs that run");
    assert_eq!((&again[0].id, again[0].tries), (&last.id, 2));
}

#[tokio::test]
async fn nothing_is_left_behind_once_all_jobs_are_done() {
    let Some((queue, client, key_prefix)) = queue().await else {
        return;
    };
    for id in ["a", "b"] {
        queue.send(JOB, id, "work").await.unwrap();
    }
    let leased = queue.receive(JOB, 2, Duration::ZERO, LEASE).await.unwrap();
    queue.extend(JOB, &leased[0], Duration::MAX).await.unwrap();
    queue.finish(JOB, &leased[0]).await.unwrap();
    queue.fail(JOB, &leased[1]).await.unwrap();
    assert!(!keys(&client, &key_prefix).await.is_empty());

    queue.retry_failed(JOB).await.unwrap();
    let again = queue.receive(JOB, 1, Duration::ZERO, LEASE).await.unwrap();
    queue.finish(JOB, &again[0]).await.unwrap();
    assert_eq!(keys(&client, &key_prefix).await, [] as [String; 0]);
}

/// Somebody deleted the content of a job by hand, or Redis did to make room.
#[tokio::test]
async fn a_job_without_its_content_does_not_hold_up_others() {
    let Some((queue, client, key_prefix)) = queue().await else {
        return;
    };
    queue.send(JOB, "lost", "work").await.unwrap();
    let jobs = format!("{{{key_prefix}:{JOB}}}:jobs");
    assert!(client.delete(&jobs).await.unwrap());
    queue.send(JOB, "kept", "work").await.unwrap();

    let received = queue.receive(JOB, 1, Duration::from_secs(2), LEASE).await;
    assert_eq!(received.unwrap()[0].id, "kept");
}

/// Send jobs until Redis has no memory left, the last ones so small that hardly a byte is free.
async fn fill(queue: &RedisQueue) {
    for size in [100_000, 1_000, 10] {
        let text = "x".repeat(size);
        let mut sent = 0;
        while queue.send(JOB, &common::unique("job"), &text).await.is_ok() {
            sent += 1;
            assert!(sent < 1000, "this Redis has no limit");
        }
    }
}

/// The jobs themselves can fill the memory, and only doing them makes room again.
#[tokio::test]
async fn the_jobs_in_a_full_redis_can_be_done() {
    // One of its own, because nobody else can write to it meanwhile.
    let url = common::small_redis_url();
    if !common::available("the small Redis", &url).await {
        return;
    }
    let config = RedisConfig {
        url,
        ..Default::default()
    };
    let client = Redis::connect(&config).await.unwrap();
    let key_prefix = common::unique("test");
    let queue = RedisQueue::new(client.clone(), &key_prefix);
    let test = async {
        for id in ["a", "b", "c"] {
            queue.send(JOB, id, "work").await.unwrap();
        }
        fill(&queue).await;
        let leased = queue.receive(JOB, 3, Duration::ZERO, LEASE).await.unwrap();
        assert_eq!(leased.len(), 3);
        fill(&queue).await;
        queue.extend(JOB, &leased[0], LEASE).await.unwrap();
        fill(&queue).await;
        queue.fail(JOB, &leased[1]).await.unwrap();
        fill(&queue).await;
        assert_eq!(queue.retry_failed(JOB).await.unwrap(), 1);
        fill(&queue).await;
        queue.finish(JOB, &leased[2]).await.unwrap();
    };
    let result = AssertUnwindSafe(test).catch_unwind().await;
    for key in keys(&client, &key_prefix).await {
        client.delete(&key).await.unwrap();
    }
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
async fn an_outage_is_temporary() {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&url)).await;
    let section = QueueConfig {
        key_prefix: common::unique("test"),
        // Its own Redis wins over the shared one, which would refuse to connect.
        redis: Some(RedisConfig {
            url: format!("redis://{}", proxy.address),
            ..Default::default()
        }),
        ..QueueConfig::new(QueueKind::Redis)
    };
    let shared = Config {
        redis: Some(RedisConfig {
            url: "redis://127.0.0.1:1".into(),
            ..Default::default()
        }),
        ..Config::default()
    };
    let queue = Queue::connect(&section, &shared).await.unwrap();
    queue.check(&[JOB]).await.unwrap();
    assert_eq!(
        common::run_check(queue.health()).await,
        ("queue".into(), None)
    );

    proxy.cut();
    let error = queue.failed(JOB).await.unwrap_err();
    assert!(matches!(error, QueueError::Unavailable(_)), "{error:?}");
    assert!(common::run_check(queue.health()).await.1.is_some());
}

#[tokio::test]
async fn a_queue_that_is_not_required_does_not_stop_the_start() {
    let (logs, _guard) = Logs::capture();
    let config = Config {
        redis: Some(RedisConfig {
            url: "redis://:hunter2@127.0.0.1:1".into(),
            ..Default::default()
        }),
        ..Config::default()
    };
    let section = QueueConfig {
        key_prefix: "test".into(),
        required: false,
        ..QueueConfig::new(QueueKind::Redis)
    };
    let queue = Queue::connect(&section, &config).await.unwrap();
    let logs = logs.text();
    assert!(
        logs.contains("WARN") && logs.contains("127.0.0.1:1"),
        "{logs}"
    );
    assert!(!logs.contains("hunter2"), "{logs}");
    assert!(queue.check(&[JOB]).await.unwrap_err().is_temporary());
}

#[tokio::test]
async fn settings_that_cannot_work_name_what_is_missing() {
    let named = QueueConfig {
        key_prefix: "test".into(),
        ..QueueConfig::new(QueueKind::Redis)
    };
    for (section, missing) in [
        (QueueConfig::new(QueueKind::Redis), "`queue.key_prefix`"),
        (named, "`redis`"),
    ] {
        let error = Queue::connect(&section, &Config::default()).await;
        let error = error.err().unwrap();
        assert!(matches!(error, QueueError::InvalidConfig(_)), "{error:?}");
        assert!(error.to_string().contains(missing), "{error}");
    }
}

/// Waiting is done with short commands, so the limit on replies does not cut it off.
#[tokio::test]
async fn long_waits_outlast_the_reply_limit() {
    let Some((queue, ..)) = queue().await else {
        return;
    };
    let late = async {
        tokio::time::sleep(Duration::from_millis(6500)).await;
        queue.send(JOB, "late", "work").await.unwrap();
    };
    let receive = queue.receive(JOB, 1, Duration::from_secs(30), LEASE);
    let (received, ()) = tokio::join!(receive, late);
    assert_eq!(received.unwrap()[0].id, "late");
}
