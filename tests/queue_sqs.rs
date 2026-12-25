//! `SqsQueue` against the rules that every queue keeps, on an SQS-compatible server.
#![cfg(feature = "sqs")]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/aws/limits.rs"]
mod limits;
#[path = "support/http/mod.rs"]
mod server;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use aws_config::{BehaviorVersion, Region};
use aws_sdk_sqs::{
    Client,
    config::{Credentials, retry::RetryConfig},
    types::QueueAttributeName,
};
use common::contract::{Backend, JOB, OTHER_JOB};
use dayzero::config::{AwsOverride, Config, JobsConfig, QueueConfig, QueueKind};
use dayzero::jobs::{JobMessage, Worker};
use dayzero::queue::{JobName, Queue, QueueError, QueueProvider, SqsQueue};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use limits::{Limits, of_the_app};
use serde_json::json;
use server::{Reply, Server};

const TRIES: u32 = 13;
/// SQS counts in whole seconds, and two leave room for slow requests.
const LEASE: Duration = Duration::from_secs(2);

fn sdk_client(endpoint: &str) -> Client {
    Client::from_conf(
        aws_sdk_sqs::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .endpoint_url(endpoint)
            .credentials_provider(Credentials::new("test", "test", None, None, "test"))
            .retry_config(RetryConfig::disabled())
            .build(),
    )
}

async fn client() -> Option<Client> {
    let endpoint = common::aws_endpoint();
    common::available("SQS", &endpoint)
        .await
        .then(|| sdk_client(&endpoint))
}

async fn create_queue(client: &Client, name: String) -> String {
    let created = client.create_queue().queue_name(name).send().await;
    created.unwrap().queue_url.unwrap()
}

/// Queues for both jobs of the suite, deleted by nobody: the server keeps them in memory.
async fn create_queues(client: &Client, key_prefix: &str) {
    for job in [JOB, OTHER_JOB] {
        create_queue(client, format!("{key_prefix}-{job}")).await;
        create_queue(client, format!("{key_prefix}-{job}-dlq")).await;
    }
}

async fn backend() -> Option<Backend> {
    let (client, key_prefix) = (client().await?, common::unique("test"));
    create_queues(&client, &key_prefix).await;
    Some(Backend::new(
        Arc::new(SqsQueue::from_client(client.clone(), &key_prefix, TRIES)),
        Arc::new(SqsQueue::from_client(client, key_prefix, TRIES)),
        LEASE,
    ))
}

common::contract::contract_tests!(super::backend);

#[tokio::test]
async fn every_missing_queue_is_named() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queue(&client, format!("{key_prefix}-{JOB}")).await;
    let queue = SqsQueue::from_client(client, &key_prefix, TRIES);

    let error = queue.check(&[JOB, OTHER_JOB]).await.unwrap_err();
    let QueueError::Missing(names) = error else {
        panic!("{error:?}");
    };
    let expected = ["work-dlq", "other-work", "other-work-dlq"];
    assert_eq!(names, expected.map(|name| format!("{key_prefix}-{name}")));

    // Sending does not create it either.
    let error = queue.send(OTHER_JOB, "1", "work").await.unwrap_err();
    assert!(matches!(error, QueueError::Missing(_)), "{error:?}");
}

/// SQS would move the job away before dayzero has used up its tries.
#[tokio::test]
async fn a_redrive_policy_that_gives_up_too_early_is_refused() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let failed = create_queue(&client, format!("{key_prefix}-{JOB}-dlq")).await;
    let url = create_queue(&client, format!("{key_prefix}-{JOB}")).await;
    let attributes = client
        .get_queue_attributes()
        .queue_url(failed)
        .attribute_names(QueueAttributeName::QueueArn)
        .send()
        .await
        .unwrap();
    let arn = &attributes.attributes.unwrap()[&QueueAttributeName::QueueArn];
    let queue = SqsQueue::from_client(client.clone(), &key_prefix, TRIES);
    for (receives, accepted) in [(json!(5), false), (json!("12"), false), (json!(13), true)] {
        let policy = json!({ "deadLetterTargetArn": arn, "maxReceiveCount": receives });
        client
            .set_queue_attributes()
            .queue_url(&url)
            .attributes(QueueAttributeName::RedrivePolicy, policy.to_string())
            .send()
            .await
            .unwrap();
        match queue.check(&[JOB]).await {
            Ok(()) => assert!(accepted, "{receives} was accepted"),
            Err(error) => {
                assert!(!accepted, "{error}");
                assert!(matches!(error, QueueError::InvalidConfig(_)), "{error:?}");
                assert!(error.to_string().contains("maxReceiveCount"), "{error}");
            }
        }
    }
}

/// SQS takes whole seconds. Rounding 500 ms down would release the job.
#[tokio::test]
async fn short_leases_round_up() {
    let Some(b) = backend().await else { return };
    b.queue.send(JOB, "1", "work").await.unwrap();
    let wait = Duration::from_secs(2);
    let leased = b.queue.receive(JOB, 1, wait, LEASE).await.unwrap();
    let short = Duration::from_millis(500);
    let lasts = b.queue.extend(JOB, &leased[0], short).await.unwrap();
    assert_eq!(lasts, Duration::from_secs(1));
    let other = b.other.receive(JOB, 1, Duration::ZERO, LEASE).await;
    assert!(other.unwrap().is_empty());
}

/// Moving a job takes two requests. The worker repeats the move after an outage, and the job must
/// not stand twice among the failed ones: it would run twice when they are sent again.
#[tokio::test]
async fn a_move_that_breaks_in_the_middle_is_finished_and_not_repeated() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let server = common::aws_endpoint();
    let broken = common::breaking_at(common::host_port(&server), "DeleteMessage", 1).await;
    let queue = SqsQueue::from_client(sdk_client(&format!("http://{broken}")), &key_prefix, TRIES);
    queue.send(JOB, "1", "work").await.unwrap();
    let wait = Duration::from_secs(2);
    let leased = queue.receive(JOB, 1, wait, Duration::from_secs(60)).await;
    let leased = leased.unwrap().remove(0);

    let error = queue.fail(JOB, &leased).await.unwrap_err();
    assert!(matches!(error, QueueError::Unavailable(_)), "{error:?}");
    queue.fail(JOB, &leased).await.unwrap();
    assert_eq!(queue.failed(JOB).await.unwrap(), 1);
    // It is gone from where it waited, too.
    assert!(matches!(
        queue.finish(JOB, &leased).await,
        Err(QueueError::LeaseLost(_))
    ));
}

/// An outage for one job must not leave the others half moved, or they would run twice.
#[tokio::test]
async fn an_outage_while_failed_jobs_are_sent_again_repeats_none_of_them() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let direct = SqsQueue::from_client(client.clone(), &key_prefix, TRIES);
    let failed = create_queue(&client, format!("{key_prefix}-{JOB}-dlq")).await;
    for text in ["one", "two", "three"] {
        let job = client.send_message().queue_url(&failed).message_body(text);
        job.send().await.unwrap();
    }

    let server = common::aws_endpoint();
    let broken = common::breaking_at(common::host_port(&server), "SendMessage", 1).await;
    let queue = SqsQueue::from_client(sdk_client(&format!("http://{broken}")), &key_prefix, TRIES);
    let error = queue.retry_failed(JOB).await.unwrap_err();
    assert!(matches!(error, QueueError::Unavailable(_)), "{error:?}");
    let sent = direct.receive(JOB, 10, Duration::ZERO, LEASE).await;
    let sent = sent.unwrap().len();
    assert_eq!((sent, direct.failed(JOB).await.unwrap()), (2, 1));
}

/// SQS gives a job another id each time it moves. One that nobody can read has no id of dayzero
/// either, and with a single try the worker gives it up faster than `retry_failed` asks again.
#[tokio::test(flavor = "multi_thread")]
async fn sending_unreadable_jobs_back_ends_although_they_fail_again_at_once() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let failed = create_queue(&client, format!("{key_prefix}-{JOB}-dlq")).await;
    for text in ["one", "two"] {
        let job = client.send_message().queue_url(&failed).message_body(text);
        job.send().await.unwrap();
    }

    let queue = Queue::new(SqsQueue::from_client(client, &key_prefix, 1));
    let config = JobsConfig {
        tries: 1,
        ..JobsConfig::default()
    };
    let worker = Worker::new(queue.clone(), JOB, &config).unwrap();
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let stop = shutdown.clone();
    let working = tokio::spawn(async move {
        let work = async |_: JobMessage| Ok::<_, dayzero::Error>(());
        worker.run(&stop, work).await;
    });
    let sent = tokio::time::timeout(Duration::from_secs(20), queue.retry_failed(JOB)).await;
    shutdown.trigger();
    working.await.unwrap();
    assert_eq!(sent.expect("it goes on for ever").unwrap(), 2);
    assert_eq!(queue.failed(JOB).await.unwrap(), 2);
}

/// SQS hands out at most 10 jobs at once, and all of them can be such equal ones. Only another
/// program writes those, because each job of dayzero has an id in its text.
#[tokio::test]
async fn equal_jobs_that_nobody_can_read_do_not_keep_the_others_from_being_sent_back() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let failed = create_queue(&client, format!("{key_prefix}-{JOB}-dlq")).await;
    let good = r#"{"version":1,"id":"a","content":1}"#;
    for text in [["ping"; 25].as_slice(), &[good]].concat() {
        let job = client.send_message().queue_url(&failed).message_body(text);
        job.send().await.unwrap();
    }

    let queue = SqsQueue::from_client(client, &key_prefix, TRIES);
    assert_eq!(queue.retry_failed(JOB).await.unwrap(), 2);
    let sent = queue.receive(JOB, 10, Duration::ZERO, LEASE).await.unwrap();
    let mut sent: Vec<_> = sent.iter().map(|job| job.text.as_str()).collect();
    sent.sort_unstable();
    assert_eq!(sent, ["ping", good]);
    assert_eq!(queue.failed(JOB).await.unwrap(), 24);
}

/// SQS refuses every such request, and its answer does not name the setting. An app with its own
/// `main` has no start check that does.
#[tokio::test]
async fn a_lease_that_sqs_does_not_take_is_refused_by_the_name_of_its_setting() {
    // Nothing answers there, so a request that is sent fails in another way.
    let offline = SqsQueue::from_client(sdk_client("http://127.0.0.1:1"), "x", TRIES);
    let most = Duration::from_secs(43_200);
    let error = async |lease| {
        let taken = offline.receive(JOB, 1, Duration::ZERO, lease).await;
        taken.unwrap_err()
    };
    let refused = error(most + Duration::from_millis(1)).await;
    assert!(
        matches!(refused, QueueError::InvalidConfig(_)),
        "{refused:?}"
    );
    let expected = "`jobs.lease_secs` is 43201, and SQS takes at most 43200";
    assert!(refused.to_string().contains(expected), "{refused}");
    let sent = error(most).await;
    assert!(matches!(sent, QueueError::Unavailable(_)), "{sent:?}");

    // A worker cannot return an error, so it logs this one.
    let config = JobsConfig {
        lease_secs: 43_201,
        ..JobsConfig::default()
    };
    let (logs, _guard) = common::Logs::capture();
    let worker = Worker::new(Queue::new(offline), JOB, &config).unwrap();
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let work = worker.run(&shutdown, async |_| Ok::<_, dayzero::Error>(()));
    let _ = tokio::time::timeout(Duration::from_millis(200), work).await;
    assert!(logs.text().contains(expected), "{}", logs.text());
}

/// It never takes a job, so the length of a lease does not matter to it.
#[tokio::test]
async fn an_app_that_only_sends_jobs_may_have_any_lease() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let mut config = Config::default();
    config.jobs.lease_secs = 43_201;
    config.aws.endpoint = common::aws_endpoint();
    config.aws.access_key = "test".into();
    config.aws.secret_key = "test".into();
    let section = QueueConfig {
        key_prefix,
        ..QueueConfig::new(QueueKind::Sqs)
    };
    let queue = Queue::connect(&section, &config).await.unwrap();
    queue.check(&[JOB, OTHER_JOB]).await.unwrap();
    let work = JobName::<String>::new(JOB);
    queue.send(work, "x".into()).await.unwrap();
}

/// One attempt per request.
#[tokio::test]
async fn outages_are_temporary_and_do_not_hang() {
    let offline = SqsQueue::from_client(sdk_client("http://127.0.0.1:1"), "x", TRIES);
    let error = offline.send(JOB, "1", "work").await.unwrap_err();
    assert!(matches!(error, QueueError::Unavailable(_)), "{error:?}");
    let offline = Queue::new(offline);
    assert!(common::run_check(offline.health()).await.1.is_some());

    let endpoint = format!("http://{}", common::black_hole().await);
    let silent = SqsQueue::from_client(sdk_client(&endpoint), "x", TRIES);
    let started = Instant::now();
    let error = silent.receive(JOB, 1, Duration::from_secs(1), LEASE).await;
    let error = error.unwrap_err();
    assert!(matches!(error, QueueError::Unavailable(_)), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "took {:?}",
        started.elapsed()
    );
}

/// The section's own AWS settings win over the shared ones, which nothing answers.
#[tokio::test]
async fn the_settings_can_choose_it() {
    let Some(client) = client().await else { return };
    let key_prefix = common::unique("test");
    create_queues(&client, &key_prefix).await;
    let mut config = Config::default();
    config.aws.endpoint = "http://127.0.0.1:1".into();
    let section = QueueConfig {
        key_prefix,
        aws: AwsOverride {
            endpoint: common::aws_endpoint(),
            access_key: "test".into(),
            secret_key: "test".into(),
            ..AwsOverride::default()
        },
        ..QueueConfig::new(QueueKind::Sqs)
    };
    let queue = Queue::connect(&section, &config).await.unwrap();
    queue.check(&[JOB, OTHER_JOB]).await.unwrap();
    assert_eq!(
        common::run_check(queue.health()).await,
        ("queue".into(), None)
    );

    let nameless = QueueConfig::new(QueueKind::Sqs);
    let error = Queue::connect(&nameless, &config).await.err().unwrap();
    assert!(error.to_string().contains("`queue.key_prefix`"), "{error}");
}

/// A long wait may take longer than the limit on other requests.
#[tokio::test]
async fn long_waits_outlast_the_request_limit() {
    let Some(b) = backend().await else { return };
    let late = async {
        tokio::time::sleep(Duration::from_millis(11_500)).await;
        b.other.send(JOB, "1", "late").await.unwrap();
    };
    let receive = b.queue.receive(JOB, 1, Duration::from_secs(30), LEASE);
    let (received, ()) = tokio::join!(receive, late);
    assert_eq!(received.unwrap()[0].text, "late");
}

/// Waiting for a job takes time on top of what the app allows for an attempt.
#[tokio::test]
async fn an_sdk_client_that_the_app_built_keeps_its_time_limits() {
    let server = Server::start(|request, _| {
        let action = request.header("x-amz-target").unwrap();
        Reply::json(match action.ends_with("ReceiveMessage") {
            true => {
                json!({ "Messages": [{ "Body": "x", "MessageId": "1", "ReceiptHandle": "r" }] })
            }
            false => json!({ "QueueUrl": "http://sqs.example/1/x-work" }),
        })
    })
    .await;
    let limits = Limits::default();
    let sdk = sdk_client(&server.url).config().to_builder();
    let sdk = sdk.timeout_config(of_the_app()).interceptor(limits.clone());
    let queue = SqsQueue::from_client(Client::from_conf(sdk.build()), "x", TRIES);
    let jobs = queue.receive(JOB, 1, Duration::from_secs(20), LEASE).await;
    queue.finish(JOB, &jobs.unwrap()[0]).await.unwrap();
    // To find the queue, to receive and to delete.
    assert_eq!(limits.attempts(), [120, 120 + 20, 120]);
}
