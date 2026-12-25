//! How a server stops, on every web framework and without one.

mod support {
    pub mod server;
}

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use dayzero::prelude::*;
use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::middleware::{IdempotencyConfig, Per, idempotency};
use dayzero::server::routes::Service;
use futures::{StreamExt, stream};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use support::server::wire::{Client, ask, get};
use support::server::{Framework, LIMIT, Running, no_delay};

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<&'static str>>>);

impl Events {
    fn push(&self, event: &'static str) {
        self.0.lock().unwrap().push(event);
    }

    fn list(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }

    /// Records the event when dropped.
    fn on_drop(&self, event: &'static str) -> OnDrop {
        OnDrop(self.clone(), event)
    }
}

struct OnDrop(Events, &'static str);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.push(self.1);
    }
}

const fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

fn timings(drain_delay: Duration, grace_period: Duration) -> ShutdownTimings {
    ShutdownTimings {
        drain_delay,
        grace_period,
        cleanup_timeout: Duration::from_secs(5),
    }
}

fn connect(routes: Routes) -> Service {
    routes.connect(&Clients::default()).unwrap()
}

fn hello() -> Routes {
    Routes::new("/").get("/", async || "hello", Access::Public)
}

/// Stop as an app does: the server first, and then the tasks and the cleanup hooks.
async fn stop(server: Running) {
    let shutdown = server.shutdown.clone();
    server.stop().await;
    shutdown.run_cleanup().await;
}

fn record_cleanup(shutdown: &Shutdown, events: &Events) {
    let events = events.clone();
    shutdown.on_cleanup("record", move || async move { events.push("cleanup") });
}

#[tokio::test]
async fn an_open_request_finishes_while_new_connections_are_refused() {
    for framework in Framework::ALL {
        let events = Events::default();
        let (started, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let handler = {
            let (events, started, release) = (events.clone(), started.clone(), release.clone());
            move || {
                let events = events.clone();
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    events.push("request");
                    "done"
                }
            }
        };
        let service = connect(Routes::new("/").get("/", handler, Access::Public));
        let server = framework.serve(service).await;
        record_cleanup(&server.shutdown, &events);
        let mut client = Client::connect(server.addr).await;
        client.send(&get("/")).await;
        started.notified().await;

        server.shutdown.trigger();
        let refused = async {
            while TcpStream::connect(server.addr).await.is_ok() {
                sleep(ms(5)).await;
            }
        };
        let refused = timeout(LIMIT, refused).await;
        refused.expect("the listener stayed open");
        assert!(!server.task.is_finished(), "{framework:?}");

        release.notify_one();
        let answer = client.answer(false).await;
        assert_eq!(answer.status, Some(200), "{framework:?}");
        assert_eq!(answer.header("connection"), Some("close"), "{framework:?}");
        assert_eq!(answer.body, "done");
        stop(server).await;
        assert_eq!(events.list(), ["request", "cleanup"], "{framework:?}");
    }
}

#[tokio::test]
async fn requests_are_answered_during_the_drain_delay() {
    for framework in Framework::ALL {
        let drain = ms(500);
        let server = framework
            .serve_with(connect(hello()), timings(drain, LIMIT), |_| {})
            .await;
        let mut existing = Client::connect(server.addr).await;
        assert_eq!(existing.get("/").await.body, "hello");

        let start = Instant::now();
        server.shutdown.trigger();
        let mut new = Client::connect(server.addr).await;
        for client in [&mut existing, &mut new] {
            for _ in 0..2 {
                assert_eq!(client.get("/").await.body, "hello", "{framework:?}");
            }
        }
        server.stopped().await;
        assert!(
            start.elapsed() >= drain,
            "{framework:?} cut the delay short"
        );
    }
}

#[tokio::test]
async fn stuck_requests_are_dropped_after_the_grace_period_and_before_cleanup() {
    for framework in Framework::ALL {
        let events = Events::default();
        let started = Arc::new(Notify::new());
        let handler = {
            let (events, started) = (events.clone(), started.clone());
            move || {
                let events = events.clone();
                let started = started.clone();
                async move {
                    let _guard = events.on_drop("handler dropped");
                    started.notify_one();
                    std::future::pending::<()>().await;
                }
            }
        };
        // Sends its headers and first chunk, then hangs.
        let streaming = {
            let events = events.clone();
            move || {
                let events = events.clone();
                async move {
                    let guard = events.on_drop("body dropped");
                    let hang = stream::pending().inspect(move |_: &std::io::Result<_>| {
                        let _ = &guard;
                    });
                    let chunk = stream::iter([Ok("chunk".into())]);
                    Response::new(Body::from_stream(chunk.chain(hang)))
                }
            }
        };
        let routes = Routes::new("/").get("/stuck", handler, Access::Public).get(
            "/stream",
            streaming,
            Access::Public,
        );
        let grace = ms(150);
        let server = framework
            .serve_with(connect(routes), timings(Duration::ZERO, grace), |_| {})
            .await;
        record_cleanup(&server.shutdown, &events);
        let mut stuck = Client::connect(server.addr).await;
        let mut stream = Client::connect(server.addr).await;
        stuck.send(&get("/stuck")).await;
        started.notified().await;
        stream.send(&get("/stream")).await;
        assert!(stream.until("chunk").await);

        let start = Instant::now();
        stop(server).await;
        let elapsed = start.elapsed();
        assert!(elapsed >= grace, "{framework:?} cut the grace period short");
        assert!(elapsed < ms(1000), "{framework:?} took {elapsed:?}");
        assert_eq!(stuck.rest().await, "", "no answer for a dropped request");
        let rest = stream.rest().await;
        assert!(
            !rest.ends_with("0\r\n\r\n"),
            "{framework:?}: looks complete"
        );

        let mut events = events.list();
        assert_eq!(events.pop(), Some("cleanup"), "{framework:?}");
        events.sort_unstable();
        assert_eq!(events, ["body dropped", "handler dropped"], "{framework:?}");
    }
}

#[tokio::test]
async fn idle_connections_do_not_hold_up_the_stop() {
    for framework in Framework::ALL {
        let server = framework
            .serve_with(
                connect(hello()),
                timings(Duration::ZERO, Duration::from_secs(60)),
                |_| {},
            )
            .await;
        let mut unused = Client::connect(server.addr).await;
        // Connected after `unused`, so its answer shows that both were accepted.
        let mut keep_alive = Client::connect(server.addr).await;
        keep_alive.get("/").await;
        server.stop().await;
        assert_eq!(keep_alive.rest().await, "", "{framework:?}");
        assert_eq!(unused.rest().await, "", "{framework:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_server_stops_even_when_a_handler_blocks_its_thread() {
    for framework in Framework::ALL {
        let started = Arc::new(Notify::new());
        let (release, blocked) = mpsc::channel::<()>();
        let blocked = Arc::new(Mutex::new(blocked));
        let handler = {
            let started = started.clone();
            move || {
                let started = started.clone();
                let blocked = blocked.clone();
                async move {
                    started.notify_one();
                    let _ = blocked.lock().unwrap().recv();
                }
            }
        };
        let service = connect(Routes::new("/").get("/", handler, Access::Public));
        let server = framework
            .serve_with(service, timings(Duration::ZERO, ms(50)), |_| {})
            .await;
        let mut client = Client::connect(server.addr).await;
        client.send(&get("/")).await;
        started.notified().await;
        server.stop().await;
        drop(release);
    }
}

#[tokio::test]
async fn a_server_that_is_stopped_before_it_starts_ends_at_once() {
    for framework in Framework::ALL {
        let server = framework
            .serve_with(connect(hello()), no_delay(), |app| app.shutdown.trigger())
            .await;
        server.stopped().await;
    }
}

#[tokio::test]
async fn connections_without_complete_headers_are_closed_after_the_header_timeout() {
    for framework in Framework::ALL {
        let server = framework
            .serve_with(connect(hello()), no_delay(), |app| {
                app.config.header_timeout_secs = 1;
            })
            .await;
        let start = Instant::now();
        let silent = async { Client::connect(server.addr).await.rest().await };
        // Keeps sending, but never finishes the headers: progress must not extend the limit.
        let trickling = async {
            let mut client = Client::connect(server.addr).await;
            client.send(b"GET / HTTP/1.1\r\nx-slow: ").await;
            while client.send(b"a").await {
                sleep(ms(20)).await;
            }
        };
        let idle = async {
            let mut client = Client::connect(server.addr).await;
            assert_eq!(client.get("/").await.body, "hello");
            client.rest().await
        };
        let closed = async { tokio::join!(silent, trickling, idle) };
        // The client reads for 5 seconds, so a connection that stays open leaves a mark.
        let (silent, (), idle) = timeout(LIMIT, closed).await.expect("not closed");
        assert!(
            start.elapsed() >= ms(1000),
            "{framework:?} closed too early"
        );
        for received in [silent, idle] {
            let wrong = received.contains("200 OK") || received.contains("no answer in time");
            assert!(!wrong, "{framework:?}: {received}");
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn the_header_timeout_does_not_cut_off_slow_handlers_uploads_or_streams() {
    let step = ms(500);
    let slow = move || async move {
        sleep(step * 3).await;
        "slow"
    };
    let stream = move || async move {
        let chunks = stream::iter(["a", "b", "c", "end"]);
        Response::new(Body::from_stream(chunks.then(move |chunk| async move {
            sleep(step).await;
            Ok::<_, std::io::Error>(chunk.into())
        })))
    };
    let routes = Routes::new("/")
        .get("/slow", slow, Access::Public)
        .post(
            "/upload",
            async |body: bytes::Bytes| Response::new(body.into()),
            Access::Public,
        )
        .get("/stream", stream, Access::Public);
    let check = |framework: Framework| {
        let service = connect(routes.clone());
        async move {
            let server = framework
                .serve_with(service, no_delay(), |app| {
                    app.config.header_timeout_secs = 1
                })
                .await;
            let slow = async {
                let mut client = Client::connect(server.addr).await;
                // Twice, to show that a finished request leaves the connection usable.
                for _ in 0..2 {
                    assert_eq!(client.get("/slow").await.body, "slow", "{framework:?}");
                }
            };
            let upload = async {
                let mut client = Client::connect(server.addr).await;
                let head = b"POST /upload HTTP/1.1\r\nhost: test\r\ncontent-length: 4\r\n\r\n";
                client.send(head).await;
                for byte in b"body" {
                    sleep(step).await;
                    client.stream.write_all(&[*byte]).await.unwrap();
                }
                assert_eq!(client.answer(false).await.body, "body", "{framework:?}");
            };
            let stream = async {
                let answer = Client::connect(server.addr).await.get("/stream").await;
                assert_eq!(answer.body, "abcend", "{framework:?}");
                assert!(answer.complete, "{framework:?}");
            };
            tokio::join!(slow, upload, stream);
            server.stop().await;
        }
    };
    futures::future::join_all(Framework::ALL.iter().map(|framework| check(*framework))).await;
}

/// Actix counts on threads of its own, whose clock a test cannot move.
#[tokio::test]
async fn an_idle_connection_stays_open_for_75_seconds() {
    /// Move the clock without letting it jump on its own while the network is busy.
    async fn skip(seconds: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::time::resume();
    }

    let server = Framework::Plain.serve(connect(hello())).await;
    let mut client = Client::connect(server.addr).await;
    // The answer shows that the server is now waiting for the next request.
    client.get("/").await;
    skip(74).await;
    let early = timeout(ms(50), client.stream.readable()).await;
    assert!(early.is_err(), "closed before 75 seconds");
    skip(2).await;
    let rest = timeout(Duration::from_secs(2), client.rest()).await;
    assert_eq!(rest.expect("still open after 75 seconds"), "");
    server.stop().await;
}

/// Serve one request and one task, each ending this long after shutdown begins, and return
/// what happened and how long it took.
async fn together(
    framework: Framework,
    request: Duration,
    task: Duration,
) -> (Vec<&'static str>, String, Duration) {
    let events = Events::default();
    let started = Arc::new(Notify::new());
    let trigger = Arc::new(Notify::new());
    let handler = {
        let (events, started, trigger) = (events.clone(), started.clone(), trigger.clone());
        move || {
            let events = events.clone();
            let started = started.clone();
            let trigger = trigger.clone();
            async move {
                started.notify_one();
                trigger.notified().await;
                sleep(request).await;
                events.push("request");
                "done"
            }
        }
    };
    let service = connect(Routes::new("/").get("/", handler, Access::Public));
    let server = framework
        .serve_with(service, timings(Duration::ZERO, GRACE), |_| {})
        .await;
    record_cleanup(&server.shutdown, &events);
    let done = events.clone();
    server.shutdown.spawn("worker", move |shutdown| async move {
        shutdown.triggered().await;
        sleep(task).await;
        done.push("task");
    });
    let mut client = Client::connect(server.addr).await;
    client.send(&get("/")).await;
    started.notified().await;

    let start = Instant::now();
    trigger.notify_one();
    stop(server).await;
    let elapsed = start.elapsed();
    let body = client.answer(false).await.body;
    (events.list(), body, elapsed)
}

const GRACE: Duration = ms(1000);

#[tokio::test]
async fn the_hooks_run_after_both_requests_and_tasks() {
    for framework in Framework::ALL {
        let (events, body, elapsed) = together(*framework, ms(100), ms(500)).await;
        assert_eq!(events, ["request", "task", "cleanup"], "{framework:?}");
        assert_eq!(body, "done", "{framework:?}");
        assert!(
            elapsed >= ms(500) && elapsed < GRACE,
            "{framework:?}: {elapsed:?}"
        );

        let (events, _, elapsed) = together(*framework, ms(500), ms(100)).await;
        assert_eq!(events, ["task", "request", "cleanup"], "{framework:?}");
        assert!(elapsed < GRACE, "{framework:?}: {elapsed:?}");
    }
}

#[tokio::test]
async fn requests_and_tasks_share_one_grace_period() {
    for framework in Framework::ALL {
        let most = GRACE + ms(700);
        let (events, _, elapsed) = together(*framework, ms(60_000), ms(60_000)).await;
        assert_eq!(events, ["cleanup"], "{framework:?}");
        assert!(
            elapsed >= GRACE && elapsed < most,
            "{framework:?}: {elapsed:?}"
        );

        // The request uses most of it, so the task does not get a full one after that.
        let (events, _, elapsed) = together(*framework, ms(700), ms(60_000)).await;
        assert_eq!(events, ["request", "cleanup"], "{framework:?}");
        assert!(
            elapsed >= GRACE && elapsed < most,
            "{framework:?}: {elapsed:?}"
        );
    }
}

/// With an `Idempotency-Key` the handler goes on without its client, so the stop has to know it.
#[tokio::test]
async fn a_payment_whose_client_has_left_is_finished_before_the_cleanup() {
    for framework in Framework::ALL {
        let events = Events::default();
        let started = Arc::new(Notify::new());
        let pay = {
            let (events, started) = (events.clone(), started.clone());
            move || {
                let (events, started) = (events.clone(), started.clone());
                async move {
                    started.notify_one();
                    sleep(ms(500)).await;
                    events.push("paid");
                }
            }
        };
        let once = idempotency(IdempotencyConfig::default(), Per::client());
        let routes = Routes::new("/").post("/", pay, Access::Public).layer(once);
        // As `App` does it: the layers find the stop among the clients.
        let shutdown = Shutdown::new(no_delay());
        let mut clients = Clients::default();
        clients.insert(shutdown.clone());
        let service = routes.connect(&clients).unwrap();
        let own = shutdown.clone();
        let server = framework
            .serve_with(service, no_delay(), |app| app.shutdown = own)
            .await;
        record_cleanup(&shutdown, &events);

        let mut client = Client::connect(server.addr).await;
        let request = ask("POST", "/", "idempotency-key: k\r\n", b"{}");
        client.send(&request).await;
        started.notified().await;
        drop(client);
        shutdown.trigger();
        server.stopped().await;
        shutdown.run_cleanup().await;
        assert_eq!(events.list(), ["paid", "cleanup"], "{framework:?}");
    }
}
