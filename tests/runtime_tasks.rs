//! Background tasks and how shutdown waits for them.

use std::{
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};

use dayzero::runtime::{Shutdown, ShutdownTimings};
use tokio::{
    sync::oneshot,
    time::{Instant, sleep},
};

const GRACE: Duration = Duration::from_secs(30);
const CLEANUP: Duration = Duration::from_secs(5);

type Log = Arc<Mutex<Vec<&'static str>>>;

fn shutdown() -> (Shutdown, Log) {
    let shutdown = Shutdown::new(ShutdownTimings {
        drain_delay: Duration::ZERO,
        grace_period: GRACE,
        cleanup_timeout: CLEANUP,
    });
    (shutdown, Log::default())
}

fn note(log: &Log, event: &'static str) {
    log.lock().unwrap().push(event);
}

/// Notes when it is dropped, which is how an aborted task shows itself.
struct OnDrop(Log, &'static str);

impl Drop for OnDrop {
    fn drop(&mut self) {
        note(&self.0, self.1);
    }
}

fn hook(shutdown: &Shutdown, log: &Log) {
    let log = Arc::clone(log);
    shutdown.on_cleanup("hook", move || async move { note(&log, "hook") });
}

#[tokio::test(start_paused = true)]
async fn hooks_wait_for_tasks_and_every_caller_waits_once() {
    let (shutdown, log) = shutdown();
    hook(&shutdown, &log);
    let seen = Arc::clone(&log);
    shutdown.spawn("worker", |shutdown| async move {
        shutdown.triggered().await;
        sleep(Duration::from_secs(10)).await;
        note(&seen, "task");
    });
    let start = Instant::now();
    tokio::join!(shutdown.run_cleanup(), shutdown.run_cleanup());
    shutdown.run_cleanup().await;
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    assert_eq!(*log.lock().unwrap(), ["task", "hook"]);
}

#[tokio::test(start_paused = true)]
async fn a_task_that_ignores_shutdown_is_dropped_at_the_deadline_before_the_hooks() {
    let (shutdown, log) = shutdown();
    hook(&shutdown, &log);
    let dropped = OnDrop(Arc::clone(&log), "dropped");
    shutdown.spawn("stubborn", |_| async move {
        let _dropped = dropped;
        pending::<()>().await;
    });
    // Uses the whole cleanup time, to measure the total.
    shutdown.on_cleanup("hangs", pending::<()>);
    let start = Instant::now();
    shutdown.run_cleanup().await;
    assert_eq!(start.elapsed(), GRACE + CLEANUP);
    assert_eq!(
        *log.lock().unwrap(),
        ["dropped"],
        "the hanging hook ran first"
    );
}

#[tokio::test(start_paused = true)]
async fn a_panic_stops_neither_other_tasks_nor_shutdown() {
    let (shutdown, log) = shutdown();
    hook(&shutdown, &log);
    shutdown.spawn("panics when polled", |_| async { panic!("polled") });
    #[allow(unreachable_code)]
    shutdown.spawn("panics when called", |_| {
        panic!("called");
        async {}
    });
    let start = Instant::now();
    shutdown.run_cleanup().await;
    assert_eq!(start.elapsed(), Duration::ZERO, "a panicked task has ended");
    assert_eq!(*log.lock().unwrap(), ["hook"]);
}

#[tokio::test(start_paused = true)]
async fn tasks_started_during_shutdown_run_and_are_waited_for() {
    let (shutdown, log) = shutdown();
    hook(&shutdown, &log);
    shutdown.trigger();
    let outer = Arc::clone(&log);
    shutdown.spawn("parent", |shutdown| async move {
        assert!(shutdown.is_triggered());
        let inner = Arc::clone(&outer);
        shutdown.spawn("child", |_| async move {
            sleep(Duration::from_secs(3)).await;
            note(&inner, "child");
        });
        note(&outer, "parent");
    });
    shutdown.run_cleanup().await;
    assert_eq!(*log.lock().unwrap(), ["parent", "child", "hook"]);
}

#[tokio::test(start_paused = true)]
async fn nothing_starts_once_the_tasks_have_been_waited_for() {
    let (shutdown, log) = shutdown();
    let (handle, seen) = (shutdown.clone(), Arc::clone(&log));
    shutdown.on_cleanup("spawns", move || async move {
        handle.spawn("late", |_| async move { note(&seen, "late") });
        sleep(Duration::from_secs(1)).await;
    });
    shutdown.run_cleanup().await;
    let seen = Arc::clone(&log);
    shutdown.spawn("later", |_| async move { note(&seen, "later") });
    sleep(Duration::from_secs(1)).await;
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_task_that_keeps_starting_tasks_cannot_outlive_the_deadline() {
    fn again(shutdown: Shutdown) {
        shutdown.spawn("again", |shutdown| async move {
            sleep(Duration::from_secs(7)).await;
            again(shutdown);
        });
    }
    let (shutdown, _) = shutdown();
    again(shutdown.clone());
    let start = Instant::now();
    shutdown.run_cleanup().await;
    assert_eq!(start.elapsed(), GRACE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_blocking_its_thread_does_not_hold_up_shutdown() {
    let shutdown = Shutdown::new(ShutdownTimings {
        drain_delay: Duration::ZERO,
        grace_period: Duration::from_millis(100),
        cleanup_timeout: Duration::from_millis(400),
    });
    let log = Log::default();
    hook(&shutdown, &log);
    let (started, running) = oneshot::channel();
    shutdown.spawn("blocks", |_| async {
        started.send(()).unwrap();
        std::thread::sleep(Duration::from_secs(2));
    });
    running.await.unwrap();
    let start = Instant::now();
    shutdown.run_cleanup().await;
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(*log.lock().unwrap(), ["hook"]);
}

#[tokio::test]
async fn what_a_task_holds_is_freed_when_it_ends_not_at_shutdown() {
    let (shutdown, _) = shutdown();
    let held = Arc::new(());
    for _ in 0..1000 {
        let held = Arc::clone(&held);
        shutdown.spawn("short", |_| async move { drop(held) });
    }
    while Arc::strong_count(&held) > 1 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_grace_period_too_long_to_represent_still_works() {
    let shutdown = Shutdown::new(ShutdownTimings {
        grace_period: Duration::MAX,
        cleanup_timeout: Duration::MAX,
        ..Default::default()
    });
    shutdown.spawn("short", |_| sleep(Duration::from_secs(1)));
    shutdown.run_cleanup().await;
}
