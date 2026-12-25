//! How a program ends, seen from outside: what is running may finish, what does not finish does
//! not hold it up, and nothing is lost.
#![cfg(all(unix, feature = "axum", feature = "redis"))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/program/mod.rs"]
mod program;
#[allow(dead_code, reason = "not every part of it is needed here")]
#[path = "support/server/wire.rs"]
mod wire;

use std::future::pending;
use std::path::Path as File;
use std::time::Duration;

use common::{available, redis_url, unique};
use dayzero::jobs::Attempt;
use dayzero::{Axum, prelude::*};
use program::{Program, Setup, be_the_program};
use tokio::net::TcpStream;
use tokio::time::sleep;
use wire::{Client, ask, get};

/// Its content is the file that it waits for.
const WAIT: JobName<String> = JobName::new("wait");

/// Not a test of its own: it is the program that the tests below start.
#[test]
fn _program_for_work() {
    be_the_program(app);
}

fn app(name: &str) -> App {
    let app = App::new("notes").server(Axum);
    match name {
        "waits for files" => app
            .routes(
                Routes::new("/wait")
                    .get("/{file}", wait, Access::Public)
                    .post("/{file}", wait_later, Access::Public),
            )
            .jobs(Jobs::new().on(WAIT, wait_in_a_job)),
        "never becomes ready" => app.on_start(async || {
            println!("starting");
            pending().await
        }),
        "never builds its old routes" => app.server(Axum.with(old_routes, Access::Public)),
        // Nothing can end these from outside.
        "blocks" => app.routes(Routes::new("/block").post("/", block, Access::Public)),
        "never ends its last step" => app.on_stop(async || pending().await),
        other => panic!("there is no app `{other}`"),
    }
}

async fn old_routes() -> Result<axum::Router> {
    println!("starting");
    pending().await
}

async fn file(name: &str) {
    while !File::new(name).exists() {
        sleep(Duration::from_millis(5)).await;
    }
}

async fn wait(Path(name): Path<String>) -> &'static str {
    println!("the request waits");
    file(&name).await;
    "done"
}

async fn wait_later(queue: Queue, Path(name): Path<String>) -> Result<()> {
    queue.send(WAIT, name).await
}

async fn wait_in_a_job(Job(name): Job<String>, Attempt(attempt): Attempt) -> Result<()> {
    println!("job {name} waits, try {attempt}");
    file(&name).await;
    println!("job {name} is done");
    Ok(())
}

async fn block() {
    tokio::task::spawn_blocking(|| {
        loop {
            std::thread::park();
        }
    });
}

fn waits_for_files() -> Setup {
    Setup::new("waits for files").var("NOTES_QUEUE_PROVIDER", "memory")
}

/// Tell the program to stop, and wait until it knows.
async fn stop(program: &mut Program) {
    program.signal("TERM");
    program.line("shutdown started").await;
}

#[tokio::test]
async fn a_signal_ends_a_start_that_is_not_done() {
    for app in ["never becomes ready", "never builds its old routes"] {
        let mut program = Setup::new(app).start(&[]);
        program.line("starting").await;
        let ended = program.stopped().await;
        assert_eq!((ended.code, ended.err.as_str()), (Some(0), ""), "{app}");
        assert!(!ended.out.contains("ready"), "{}", ended.out);
    }
}

#[tokio::test]
async fn a_request_that_runs_may_finish() {
    let setup = waits_for_files();
    let mut program = setup.start(&[]);
    let mut client = Client::connect(program.address().await).await;
    assert!(client.send(&get("/wait/a")).await);
    program.line("the request waits").await;
    stop(&mut program).await;
    std::fs::write(setup.folder.path().join("a"), "").unwrap();
    let answer = client.answer(false).await;
    assert_eq!((answer.status, answer.body.as_str()), (Some(200), "done"));
    assert_eq!(program.ended().await.code, Some(0));
}

/// A program that shares its queue with the next copy, under a name that no other test uses.
async fn with_redis() -> Option<Setup> {
    let there = available("Redis", &redis_url()).await;
    there.then(|| {
        Setup::new("waits for files")
            .var("REDIS_URL", redis_url())
            .var("NOTES_QUEUE_PROVIDER", "redis")
            .var("NOTES_QUEUE_KEY_PREFIX", unique("app-stop"))
            .var("NOTES_JOBS_LEASE_SECS", 2)
    })
}

async fn send_job(program: &mut Program, name: &str) {
    let mut client = Client::connect(program.address().await).await;
    let path = format!("/wait/{name}");
    assert!(client.send(&ask("POST", &path, "", b"")).await);
    assert_eq!(client.answer(false).await.status, Some(200));
}

#[tokio::test]
async fn a_job_that_runs_may_finish_and_does_not_run_again() {
    let Some(setup) = with_redis().await else {
        return;
    };
    let mut first = setup.start(&[]);
    send_job(&mut first, "a").await;
    first.line("job a waits, try 1").await;
    stop(&mut first).await;
    std::fs::write(setup.folder.path().join("a"), "").unwrap();
    first.line("job a is done").await;
    assert_eq!(first.ended().await.code, Some(0));

    // The first job would come before this one.
    std::fs::write(setup.folder.path().join("b"), "").unwrap();
    let mut second = setup.start(&[]);
    send_job(&mut second, "b").await;
    second.line("job b is done").await;
    let ended = second.stopped().await;
    assert!(!ended.out.contains("job a"), "{}", ended.out);
}

#[tokio::test]
async fn a_job_that_takes_too_long_runs_again_in_the_next_copy() {
    let Some(setup) = with_redis().await else {
        return;
    };
    let setup = setup.var("NOTES_SERVER_GRACE_SECS", 1);
    let mut first = setup.start(&[]);
    send_job(&mut first, "a").await;
    first.line("job a waits, try 1").await;
    let ended = first.stopped().await;
    assert_eq!(ended.code, Some(0));
    assert!(!ended.out.contains("job a is done"), "{}", ended.out);

    std::fs::write(setup.folder.path().join("a"), "").unwrap();
    let mut second = setup.start(&["work"]);
    second.line("job a waits, try 2").await;
    second.line("job a is done").await;
    assert_eq!(second.stopped().await.code, Some(0));
}

#[tokio::test]
async fn a_copy_says_that_it_is_not_ready_before_it_closes_its_port() {
    let setup = waits_for_files().var("NOTES_SERVER_DRAIN_SECS", 3);
    std::fs::write(setup.folder.path().join("a"), "").unwrap();
    let mut program = setup.start(&[]);
    let address = program.address().await;
    let mut before = Client::connect(address).await;
    assert_eq!(before.get("/health/ready").await.status, Some(200));
    stop(&mut program).await;
    // New connections, because a load balancer still sends some.
    let ready = Client::connect(address).await.get("/health/ready").await;
    assert_eq!(ready.status, Some(503));
    let answer = Client::connect(address).await.get("/wait/a").await;
    assert_eq!(answer.status, Some(200));
    assert_eq!(program.ended().await.code, Some(0));
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn a_second_signal_ends_it_at_once() {
    let mut program = waits_for_files().start(&[]);
    let mut client = Client::connect(program.address().await).await;
    assert!(client.send(&get("/wait/never")).await);
    program.line("the request waits").await;
    stop(&mut program).await;
    program.signal("TERM");
    // 128 and the number of the signal, as a shell reports it.
    assert_eq!(program.ended().await.code, Some(143));
}

#[tokio::test]
async fn nothing_holds_up_the_end_once_the_time_is_over() {
    let short = |app| {
        Setup::new(app)
            .var("NOTES_SERVER_GRACE_SECS", 1)
            .var("NOTES_SERVER_CLEANUP_SECS", 1)
    };
    let mut blocks = short("blocks").start(&[]);
    let mut client = Client::connect(blocks.address().await).await;
    assert!(client.send(&ask("POST", "/block", "", b"")).await);
    assert_eq!(client.answer(false).await.status, Some(200));
    let mut never = short("never ends its last step").start(&[]);
    never.address().await;
    let (blocks, never) = tokio::join!(blocks.stopped(), never.stopped());
    assert_eq!((blocks.code, never.code), (Some(0), Some(0)));
    assert!(never.out.contains("cleanup timed out"), "{}", never.out);
}
