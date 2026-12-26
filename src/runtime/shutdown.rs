//! The state of stopping: when it starts, and what has to happen before the process ends.

use std::{
    future::Future,
    mem,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};

use futures::future::{BoxFuture, FutureExt, Shared};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};
use tracing::Instrument;

use crate::config::checks::LONGEST_SECS;
use crate::runtime::tasks::Tasks;
use crate::runtime::{ShutdownTimings, panic};

struct Hook {
    name: String,
    /// Gets the time at which cleanup ends.
    run: Box<dyn FnOnce(Instant) -> BoxFuture<'static, ()> + Send>,
}

enum Cleanup {
    /// Not started; hooks may still be added.
    Waiting(Vec<Hook>),
    /// Started; resolves once the hooks are done.
    Started(Shared<BoxFuture<'static, ()>>),
}

struct Inner {
    timings: ShutdownTimings,
    triggered: watch::Sender<bool>,
    cleanup: Mutex<Cleanup>,
    tasks: Tasks,
    grace_deadline: OnceLock<Instant>,
}

/// A handle on the service's shutdown state. Clones share the same state.
#[derive(Clone)]
pub struct Shutdown {
    inner: Arc<Inner>,
}

impl Shutdown {
    /// Create a handle that only [`trigger`](Self::trigger) can start.
    pub fn new(timings: ShutdownTimings) -> Self {
        Self {
            inner: Arc::new(Inner {
                timings,
                triggered: watch::Sender::new(false),
                cleanup: Mutex::new(Cleanup::Waiting(Vec::new())),
                tasks: Tasks::default(),
                grace_deadline: OnceLock::new(),
            }),
        }
    }

    /// The configured timings.
    pub fn timings(&self) -> ShutdownTimings {
        self.inner.timings
    }

    /// Begin shutdown. Later calls do nothing.
    pub fn trigger(&self) {
        let first = self
            .inner
            .triggered
            .send_if_modified(|triggered| !mem::replace(triggered, true));
        if first {
            tracing::info!("shutdown started");
        }
    }

    pub(super) fn tasks(&self) -> &Tasks {
        &self.inner.tasks
    }

    /// When the grace period ends. The first call starts it, so that requests and tasks
    /// share one.
    pub(crate) fn grace_deadline(&self) -> Instant {
        let start = || add(Instant::now(), self.inner.timings.grace_period);
        *self.inner.grace_deadline.get_or_init(start)
    }

    /// Whether shutdown has begun.
    pub fn is_triggered(&self) -> bool {
        *self.inner.triggered.borrow()
    }

    /// Wait until shutdown begins. Returns at once if it already has.
    pub fn triggered(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        // Holding the state keeps the channel open, so the wait can only end by a trigger.
        let inner = Arc::clone(&self.inner);
        async move {
            let _ = inner
                .triggered
                .subscribe()
                .wait_for(|triggered| *triggered)
                .await;
        }
    }

    /// Register a cleanup hook. Hooks run in reverse order of registration.
    ///
    /// A hook registered after cleanup began is dropped without running, and a warning
    /// is logged: running it could outlive the cleanup timeout or the process.
    ///
    /// Hooks must not block their thread: a blocked thread cannot be timed out.
    pub fn on_cleanup<F, Fut>(&self, name: impl Into<String>, hook: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on_cleanup_until(name, move |_| hook());
    }

    /// [`on_cleanup`](Self::on_cleanup) for a hook that waits for a server. It gets the time at
    /// which cleanup ends, and should wait no longer than [`time_to_wait`].
    pub(crate) fn on_cleanup_until<F, Fut>(&self, name: impl Into<String>, hook: F)
    where
        F: FnOnce(Instant) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let hook = Hook {
            name: name.into(),
            // The hook is called inside the future so that a panic in it is caught too.
            run: Box::new(move |end| async move { hook(end).await }.boxed()),
        };
        let mut cleanup = self
            .inner
            .cleanup
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Cleanup::Waiting(hooks) = &mut *cleanup {
            hooks.push(hook);
            return;
        }
        // Release the lock first: dropping the hook runs the caller's code.
        drop(cleanup);
        tracing::warn!(hook = %hook.name, "cleanup already began, hook will not run");
    }

    /// Wait for the tasks started with [`spawn`](Self::spawn), then run the cleanup hooks
    /// once, within the cleanup timeout. `App::run` does this at the end. An app with its own
    /// `main` calls it itself, once its last request has finished.
    ///
    /// Tasks have until the end of the grace period, which starts here unless the server
    /// adapter already started it.
    ///
    /// Begins shutdown if nothing has yet. Every call returns when the single run is
    /// over, and the run continues if a caller stops waiting. A panicking hook is logged
    /// and the next one runs. At the timeout the current hook is dropped, and hooks that
    /// have not started are skipped; both are logged.
    pub async fn run_cleanup(&self) {
        self.trigger();
        let done = {
            let mut cleanup = self
                .inner
                .cleanup
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match &mut *cleanup {
                Cleanup::Started(done) => done.clone(),
                Cleanup::Waiting(hooks) => {
                    let hooks = mem::take(hooks);
                    let deadline = self.grace_deadline();
                    let limit = self.inner.timings.cleanup_timeout;
                    let tasks = self.inner.tasks.clone();
                    let run = async move {
                        tasks.finish(deadline, limit / 2).await;
                        // Whatever overran the grace period comes off the time for cleanup.
                        let left = add(deadline, limit).saturating_duration_since(Instant::now());
                        run_hooks(hooks, left.min(limit)).await;
                    };
                    let task = tokio::spawn(run.in_current_span());
                    let done = task.map(|_| ()).boxed().shared();
                    *cleanup = Cleanup::Started(done.clone());
                    done
                }
            }
        };
        done.await;
    }
}

/// How long a cleanup hook may wait for a server: three quarters of the time until `end`, when
/// cleanup is over. So the hooks after it still run, whatever those before it have used up.
#[allow(dead_code, reason = "only features have something to wait for")]
pub(crate) fn time_to_wait(end: Instant) -> Duration {
    end.saturating_duration_since(Instant::now()) * 3 / 4
}

/// Add without overflowing, for settings that mean "no limit".
pub(crate) fn add(instant: Instant, duration: Duration) -> Instant {
    let longest = Duration::from_secs(LONGEST_SECS);
    instant
        .checked_add(duration.min(longest))
        .unwrap_or(instant)
}

async fn run_hooks(mut hooks: Vec<Hook>, limit: Duration) {
    let end = add(Instant::now(), limit);
    let mut current = None;
    let all = async {
        while let Some(hook) = hooks.pop() {
            let name = current.insert(hook.name);
            match panic::catch((hook.run)(end)).await {
                Ok(()) => tracing::debug!(hook = %name, "cleanup hook finished"),
                Err(message) => {
                    tracing::error!(hook = %name, panic = %message, "cleanup hook panicked");
                }
            }
        }
    };
    if timeout_at(end, all).await.is_err() {
        let skipped: Vec<_> = hooks.iter().rev().map(|hook| hook.name.as_str()).collect();
        tracing::error!(
            interrupted = current.as_deref().unwrap_or_default(),
            ?skipped,
            ?limit,
            "cleanup timed out"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{future::pending, pin::pin};

    use futures::{Stream, StreamExt, stream};
    use tokio::time::{Instant, sleep, timeout};

    use super::*;

    type Log = Arc<Mutex<Vec<&'static str>>>;

    fn shutdown() -> Shutdown {
        Shutdown::new(ShutdownTimings::default())
    }

    fn record(shutdown: &Shutdown, log: &Log, name: &'static str) {
        let log = Arc::clone(log);
        shutdown.on_cleanup(name, move || async move { log.lock().unwrap().push(name) });
    }

    #[tokio::test]
    async fn early_and_late_subscribers_both_see_the_trigger() {
        let shutdown = shutdown();
        let early = tokio::spawn(shutdown.triggered());
        tokio::task::yield_now().await;
        assert!(!shutdown.is_triggered());
        assert!(!early.is_finished());

        shutdown.clone().trigger();
        shutdown.trigger();
        assert!(shutdown.is_triggered());
        early.await.unwrap();
        timeout(Duration::from_secs(1), shutdown.triggered())
            .await
            .expect("late subscriber");
    }

    /// Compiles only while the future does not borrow the handle, which ends with the function.
    fn ticks(shutdown: Shutdown) -> impl Stream<Item = ()> + Send + 'static {
        stream::repeat(()).take_until(shutdown.triggered())
    }

    #[tokio::test]
    async fn a_stream_that_a_function_returns_ends_at_the_trigger() {
        let shutdown = shutdown();
        let mut ticks = pin!(ticks(shutdown.clone()));
        assert_eq!(ticks.next().await, Some(()));
        shutdown.trigger();
        assert_eq!(ticks.next().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_every_handle_is_not_a_trigger() {
        let shutdown = shutdown();
        let waiting = shutdown.triggered();
        drop(shutdown);
        assert!(timeout(Duration::from_secs(60), waiting).await.is_err());
    }

    #[tokio::test]
    async fn hooks_run_in_reverse_and_survive_panics() {
        let (shutdown, log) = (shutdown(), Log::default());
        record(&shutdown, &log, "first");
        shutdown.on_cleanup("panics when polled", || async { panic!("polled") });
        record(&shutdown, &log, "second");
        #[allow(unreachable_code)]
        shutdown.on_cleanup("panics when called", || {
            panic!("called");
            async {}
        });
        record(&shutdown, &log, "third");
        shutdown.run_cleanup().await;
        assert_eq!(*log.lock().unwrap(), ["third", "second", "first"]);
        assert!(shutdown.is_triggered(), "cleanup implies shutdown");
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_calls_share_one_run_and_all_wait_for_it() {
        let (shutdown, log) = (shutdown(), Log::default());
        record(&shutdown, &log, "fast");
        let slow = Arc::clone(&log);
        shutdown.on_cleanup("slow", move || async move {
            sleep(Duration::from_secs(1)).await;
            slow.lock().unwrap().push("slow");
        });
        let start = Instant::now();
        let finished = || async {
            shutdown.run_cleanup().await;
            (start.elapsed(), log.lock().unwrap().len())
        };
        let expected = (Duration::from_secs(1), 2);
        assert_eq!(
            tokio::join!(finished(), finished(), finished()),
            (expected, expected, expected)
        );
        shutdown.run_cleanup().await;
        assert_eq!(*log.lock().unwrap(), ["slow", "fast"]);
    }

    #[tokio::test(start_paused = true)]
    async fn run_continues_when_its_caller_is_cancelled() {
        let (shutdown, log) = (shutdown(), Log::default());
        record(&shutdown, &log, "after");
        shutdown.on_cleanup("slow", || sleep(Duration::from_secs(1)));
        assert!(
            timeout(Duration::from_millis(10), shutdown.run_cleanup())
                .await
                .is_err()
        );
        assert!(log.lock().unwrap().is_empty());
        shutdown.run_cleanup().await;
        assert_eq!(*log.lock().unwrap(), ["after"]);
    }

    #[tokio::test(start_paused = true)]
    async fn one_timeout_covers_all_hooks() {
        let shutdown = Shutdown::new(ShutdownTimings {
            cleanup_timeout: Duration::from_secs(5),
            ..Default::default()
        });
        let log = Log::default();
        record(&shutdown, &log, "never reached");
        shutdown.on_cleanup("hangs", pending::<()>);
        record(&shutdown, &log, "reached");
        // Uses up most of the shared budget.
        shutdown.on_cleanup("slow", || sleep(Duration::from_secs(4)));
        let start = Instant::now();
        shutdown.run_cleanup().await;
        assert_eq!(start.elapsed(), Duration::from_secs(5));
        assert_eq!(*log.lock().unwrap(), ["reached"]);
    }

    #[tokio::test]
    async fn hook_registered_after_cleanup_began_never_runs() {
        let (shutdown, log) = (shutdown(), Log::default());
        let (handle, seen) = (shutdown.clone(), Arc::clone(&log));
        shutdown.on_cleanup("registers another", move || async move {
            record(&handle, &seen, "during");
        });
        shutdown.run_cleanup().await;
        record(&shutdown, &log, "after");
        shutdown.run_cleanup().await;
        assert!(log.lock().unwrap().is_empty());
    }
}
