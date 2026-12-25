//! A worker program that is really killed in the middle of a job. The program is this test
//! binary, running `child` below.
#![cfg(all(feature = "redis", feature = "sqs"))]

#[path = "support/clients/mod.rs"]
mod common;

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use dayzero::config::{AwsConfig, Config, JobsConfig, QueueConfig, QueueKind, RedisConfig};
use dayzero::jobs::{JobMessage, Worker};
use dayzero::queue::{JobName, Queue};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use tokio::time::{Instant, sleep, timeout};

const WORK: JobName<i64> = JobName::new("work");
const PROVIDER: &str = "DAYZERO_TEST_KILLED_PROVIDER";
const KEY_PREFIX: &str = "DAYZERO_TEST_KILLED_KEY_PREFIX";
/// Shorter than the default, so that nobody has to wait for a minute.
const LEASE: Duration = Duration::from_secs(4);

async fn connect(provider: QueueKind, key_prefix: &str) -> Queue {
    let config = Config {
        redis: Some(RedisConfig {
            url: common::redis_url(),
            ..Default::default()
        }),
        aws: AwsConfig {
            endpoint: common::aws_endpoint(),
            access_key: "test".into(),
            secret_key: "test".into(),
            ..AwsConfig::default()
        },
        ..Config::default()
    };
    let section = QueueConfig {
        key_prefix: key_prefix.into(),
        ..QueueConfig::new(provider)
    };
    Queue::connect(&section, &config).await.unwrap()
}

fn worker(queue: &Queue) -> Worker {
    let config = JobsConfig {
        lease_secs: LEASE.as_secs(),
        ..JobsConfig::default()
    };
    Worker::new(queue.clone(), WORK.as_str(), &config).unwrap()
}

/// Not a test of its own: does nothing unless started by the tests below.
#[tokio::test]
async fn child() {
    let Ok(provider) = std::env::var(PROVIDER) else {
        return;
    };
    let provider = match provider.as_str() {
        "sqs" => QueueKind::Sqs,
        _ => QueueKind::Redis,
    };
    let queue = connect(provider, &std::env::var(KEY_PREFIX).unwrap()).await;
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let work = |_| async {
        println!("\nstarted");
        std::future::pending::<Result<(), String>>().await
    };
    worker(&queue).run(&shutdown, work).await;
}

async fn another_copy_runs_the_job(provider: QueueKind, name: &str, key_prefix: &str) {
    let queue = connect(provider, key_prefix).await;
    queue.send(WORK, 42).await.unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(PROVIDER, name)
        .env(KEY_PREFIX, key_prefix)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let started = tokio::task::spawn_blocking(move || {
        output
            .lines()
            .any(|line| line.is_ok_and(|line| line == "started"))
    });
    assert!(started.await.unwrap(), "the child never ran the job");

    // This copy leaves the job alone for as long as the other one lives.
    let runs = Arc::new(Mutex::new(Vec::new()));
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let (seen, stop, done) = (Arc::clone(&runs), shutdown.clone(), shutdown.clone());
    let work = move |message: JobMessage| {
        let run = (message.content::<i64>().unwrap(), message.tries);
        seen.lock().unwrap().push((run, Instant::now()));
        done.trigger();
        async { Ok::<_, String>(()) }
    };
    let looping = worker(&queue);
    let running = tokio::spawn(async move { looping.run(&stop, work).await });
    sleep(LEASE * 2).await;
    let too_early = runs.lock().unwrap().len();

    let killed = Instant::now();
    child.kill().unwrap(); // SIGKILL: no chance to give the job back.
    child.wait().unwrap();
    assert_eq!(too_early, 0, "a job that still ran was started again");

    timeout(LEASE + Duration::from_secs(30), running)
        .await
        .expect("nobody took over the job")
        .unwrap();
    let runs = runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, (42, 2));
    // The promise is a minute with a lease of 45 seconds, which leaves 15.
    let took = runs[0].1 - killed;
    assert!(took < LEASE + Duration::from_secs(15), "took {took:?}");
}

#[tokio::test]
async fn another_copy_runs_the_job_on_redis() {
    if common::available("Redis", &common::redis_url()).await {
        let key_prefix = common::unique("killed");
        another_copy_runs_the_job(QueueKind::Redis, "redis", &key_prefix).await;
    }
}

#[tokio::test]
async fn another_copy_runs_the_job_on_sqs() {
    let endpoint = common::aws_endpoint();
    if !common::available("SQS", &endpoint).await {
        return;
    }
    let client = aws_sdk_sqs::Client::from_conf(
        aws_sdk_sqs::Config::builder()
            .behavior_version(aws_config::BehaviorVersion::latest())
            .region(aws_config::Region::new("us-east-1"))
            .endpoint_url(endpoint)
            .credentials_provider(aws_sdk_sqs::config::Credentials::new(
                "test", "test", None, None, "test",
            ))
            .build(),
    );
    let key_prefix = common::unique("killed");
    for name in ["work", "work-dlq"] {
        let create = client.create_queue();
        let create = create.queue_name(format!("{key_prefix}-{name}"));
        create.send().await.unwrap();
    }
    another_copy_runs_the_job(QueueKind::Sqs, "sqs", &key_prefix).await;
}
