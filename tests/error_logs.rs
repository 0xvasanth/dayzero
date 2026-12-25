//! What an error leaves in the log, and what it keeps from the caller.

#[path = "support/calls/mod.rs"]
mod calls;
#[path = "support/clients/mod.rs"]
mod common;

use std::io;

use calls::call;
use common::Logs;
use dayzero::error::ErrorCode;
use dayzero::jobs::{Job, JobMessage, Jobs, Worker};
use dayzero::prelude::*;
use dayzero::queue::MemoryQueue;
use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::adapters::Plain;
use dayzero::testing::TestApp;

const CONTEXT: &str = "the pool at postgres://app:hunter2@db:5432/notes is full";
const LOGGED: &str = "the pool at postgres://app:***@db:5432/notes is full";
const WORK: JobName<()> = JobName::new("work");

/// An error of the app's own, which nothing has logged yet.
fn own() -> Error {
    Error::new("POOL_FULL", "Try again later")
        .with_status(503)
        .with_debug_context(CONTEXT)
}

#[test]
fn a_cause_is_logged_without_the_password_in_its_address() {
    #[derive(Debug, thiserror::Error)]
    #[error("no invoice")]
    struct Outer(#[source] io::Error);

    let (logs, _guard) = Logs::capture();
    let cause = Outer(io::Error::other(CONTEXT));
    let service = Error::from_service("billing", &cause, true);
    let internal = Error::internal(cause);
    let expected = format!("no invoice: {LOGGED}");
    assert_eq!(internal.debug_context.as_ref(), Some(&expected));
    let named = format!("billing: {expected}");
    assert_eq!(service.debug_context, Some(named));
    assert_eq!(logs.text().matches(&expected).count(), 2, "{}", logs.text());
    assert!(!logs.text().contains("hunter2"), "{}", logs.text());
}

#[tokio::test]
async fn what_the_app_adds_for_developers_is_logged_once_and_never_sent() {
    async fn fails() -> Result<()> {
        Err(own())
    }
    let (logs, _guard) = Logs::capture();
    let reply = call(&calls::get(fails), "GET", "/", &[]).await;
    assert_eq!(reply.status, 503);
    assert!(!reply.body.contains("pool at"), "{}", reply.body);
    let logs = logs.text();
    assert_eq!(logs.matches(LOGGED).count(), 1, "{logs}");
    assert!(
        logs.contains("ERROR") && logs.contains("POOL_FULL"),
        "{logs}"
    );
    assert!(!logs.contains("hunter2"), "{logs}");
}

#[tokio::test]
async fn nothing_is_logged_twice_and_a_mistake_of_the_caller_not_at_all() {
    async fn broken() -> Result<()> {
        Err(Error::internal("the first cause"))
    }
    async fn away() -> Result<()> {
        let cause = io::Error::other("the bank is away");
        Err(Error::from_service("billing", &cause, true))
    }
    async fn explained() -> Result<()> {
        Err(Error::internal("the first cause").with_debug_context("note 7"))
    }
    async fn refused() -> Result<()> {
        Err(Error::not_found("note").with_debug_context("note 7"))
    }
    let (logs, _guard) = Logs::capture();
    call(&calls::get(broken), "GET", "/", &[]).await;
    assert_eq!(logs.text().matches("the first cause").count(), 1);
    call(&calls::get(away), "GET", "/", &[]).await;
    assert_eq!(logs.text().matches("the bank is away").count(), 1);
    call(&calls::get(refused), "GET", "/", &[]).await;
    assert_eq!(logs.text().matches("note 7").count(), 0);
    // This one takes the place of a context that is in the log already.
    call(&calls::get(explained), "GET", "/", &[]).await;
    assert_eq!(logs.text().matches("the first cause").count(), 2);
    assert_eq!(logs.text().matches("note 7").count(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_job_that_fails_logs_it_with_the_name_of_the_job() {
    let (logs, _guard) = Logs::capture();
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let queue = Queue::new(MemoryQueue::new());
    queue.send(WORK, ()).await.unwrap();
    let worker = Worker::new(queue, WORK.as_str(), &Default::default()).unwrap();
    let stop = shutdown.clone();
    let work = move |_: JobMessage| {
        let stop = stop.clone();
        async move {
            stop.trigger();
            Err(own())
        }
    };
    worker.run(&shutdown, work).await;
    let logs = logs.text();
    let lines: Vec<_> = logs.lines().filter(|line| line.contains(LOGGED)).collect();
    assert_eq!(lines.len(), 1, "{logs}");
    assert!(lines[0].contains(r#"job="work""#), "{logs}");
    assert!(!logs.contains("hunter2"), "{logs}");
}

#[tokio::test]
async fn a_job_that_fails_in_a_test_shows_it_as_well() {
    async fn fails(Job(()): Job<()>) -> Result<()> {
        Err(own())
    }
    let app = App::new("notes")
        .server(Plain)
        .jobs(Jobs::new().on(WORK, fails));
    let app = TestApp::new(app).set("queue.provider", "memory");
    let app = app.start().await.unwrap();
    let (logs, _guard) = Logs::capture();
    let queue: Queue = app.clients().get().unwrap();
    queue.send(WORK, ()).await.unwrap();
    let error = app.finish_jobs().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::from("POOL_FULL"));
    assert_eq!(logs.text().matches(LOGGED).count(), 1, "{}", logs.text());
}
