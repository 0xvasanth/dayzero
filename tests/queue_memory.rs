//! `MemoryQueue` against the rules that every queue keeps.

#[path = "support/clients/mod.rs"]
mod common;

use std::{sync::Arc, time::Duration};

use common::contract::{Backend, JOB};
use dayzero::config::{Config, QueueConfig, QueueKind};
use dayzero::queue::{JobName, MemoryQueue, Queue, QueueError, QueueProvider};

async fn backend() -> Option<Backend> {
    let queue: Arc<dyn QueueProvider> = Arc::new(MemoryQueue::new());
    Some(Backend::new(
        queue.clone(),
        queue,
        Duration::from_millis(300),
    ))
}

common::contract::contract_tests!(super::backend);

#[tokio::test(start_paused = true)]
async fn follows_the_paused_clock() {
    let (queue, hour) = (MemoryQueue::new(), Duration::from_secs(3600));
    queue.send(JOB, "1", "work").await.unwrap();
    let first = queue.receive(JOB, 1, Duration::ZERO, hour).await.unwrap();

    // Waits out the lease in virtual time.
    let second = queue.receive(JOB, 1, hour * 2, hour).await.unwrap();
    assert_eq!(second[0].tries, 2);
    assert!(matches!(
        queue.finish(JOB, &first[0]).await,
        Err(QueueError::LeaseLost(_))
    ));
}

#[tokio::test]
async fn unbounded_times_do_not_overflow() {
    let queue = MemoryQueue::new();
    queue.send(JOB, "1", "work").await.unwrap();
    let leased = queue.receive(JOB, 1, Duration::MAX, Duration::MAX).await;
    let leased = leased.unwrap().remove(0);
    queue.extend(JOB, &leased, Duration::MAX).await.unwrap();
    queue.finish(JOB, &leased).await.unwrap();
}

#[tokio::test]
async fn the_settings_can_choose_it() {
    const WORK: JobName<Vec<u8>> = JobName::new(JOB);
    let settings = QueueConfig::new(QueueKind::Memory);
    let queue = Queue::connect(&settings, &Config::default()).await.unwrap();
    queue.send(WORK, vec![1, 2]).await.unwrap();
    queue.check(&[JOB]).await.unwrap();
    assert_eq!(
        common::run_check(queue.health()).await,
        ("queue".into(), None)
    );
}

/// JSON has no way to write such a map.
#[tokio::test]
async fn content_that_json_cannot_hold_is_refused_when_it_is_sent() {
    type Map = std::collections::BTreeMap<Vec<u8>, u8>;
    const WORK: JobName<Map> = JobName::new(JOB);
    let queue = Queue::new(MemoryQueue::new());
    let error = queue.send(WORK, Map::from([(vec![1], 1)])).await;
    assert_eq!(error.unwrap_err().status, 500);
}
