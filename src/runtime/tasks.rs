//! Background tasks that shutdown waits for.

use std::{
    collections::BTreeMap,
    future::Future,
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::{
    sync::watch,
    task::AbortHandle,
    time::{Instant, timeout, timeout_at},
};

use crate::context::RequestId;
use crate::runtime::{Shutdown, panic};

/// Longest wait for aborted tasks to be dropped. They normally go at once; only one that
/// is blocking its thread does not.
const ABORT_WAIT: Duration = Duration::from_secs(1);

impl Shutdown {
    /// Run a named background task that shutdown waits for.
    ///
    /// The task gets this handle, and should return soon after
    /// [`triggered`](Self::triggered) resolves. The cleanup hooks do not start until every
    /// task has ended, so a task can use the database until its last line. Tasks and
    /// requests in flight share one grace period. A task still running at its end is
    /// dropped, and named in a warning.
    ///
    /// A panic is logged with the task's name and does not affect anything else. The task
    /// is not restarted.
    ///
    /// Tasks may start others, also after shutdown has begun. Once the tasks have been
    /// waited for, a new one is not run, and a warning is logged.
    ///
    /// A task that a request starts keeps the request's id, see
    /// [`RequestId::current`](crate::context::RequestId::current). Its log lines do not carry
    /// the caller's span. Wrap each unit of work in
    /// [`instrument_work`](crate::observability::log::instrument_work) to tell them apart.
    ///
    /// Must be called inside a Tokio runtime.
    ///
    /// ```
    /// # use std::time::Duration;
    /// use dayzero::runtime::{Shutdown, ShutdownTimings};
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// let shutdown = Shutdown::new(ShutdownTimings::default());
    /// shutdown.spawn("expire sessions", |shutdown| async move {
    ///     let mut every = tokio::time::interval(Duration::from_secs(60));
    ///     loop {
    ///         tokio::select! {
    ///             () = shutdown.triggered() => break,
    ///             _ = every.tick() => { /* one round of work */ }
    ///         }
    ///     }
    /// });
    /// // `App::run` does this at the end. An app with its own `main` calls it itself.
    /// shutdown.run_cleanup().await;
    /// # }
    /// ```
    pub fn spawn<F, Fut>(&self, name: impl Into<String>, task: F)
    where
        F: FnOnce(Shutdown) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let name = name.into();
        let tasks = self.tasks();
        // Listed before it starts, so that it cannot end before it is known. No lock is
        // held while spawning, since a stopping runtime drops the task on the spot.
        let Some(entry) = tasks.enter(&name) else {
            tracing::warn!(task = %name, "tasks have already been stopped, task will not run");
            return;
        };
        let id = entry.id;
        let shutdown = self.clone();
        let work = async move {
            let _entry = entry;
            // `task` is called inside the future so that a panic in it is caught too.
            match panic::catch(async move { task(shutdown).await }).await {
                Ok(()) => tracing::debug!(task = %name, "task finished"),
                Err(message) => tracing::error!(task = %name, panic = %message, "task panicked"),
            }
        };
        let running = match RequestId::current() {
            Some(request) => tokio::spawn(request.scope(work)),
            None => tokio::spawn(work),
        };
        tasks.started(id, running.abort_handle());
    }
}

/// The tasks that are running. Clones share the same list.
#[derive(Clone, Default)]
pub(super) struct Tasks(Arc<Shared>);

#[derive(Default)]
struct Shared {
    list: Mutex<List>,
    running: watch::Sender<usize>,
}

#[derive(Default)]
struct List {
    next_id: u64,
    /// In order of start. The handle is missing for the moment it takes to spawn.
    tasks: BTreeMap<u64, (String, Option<AbortHandle>)>,
    stage: Stage,
}

#[derive(Default, PartialEq)]
enum Stage {
    #[default]
    Open,
    /// The grace period is over and everything is being dropped.
    Aborted,
    /// Every task ended by itself.
    Finished,
}

/// Takes the task off the list when it ends, however it ends.
struct Entry {
    id: u64,
    tasks: Tasks,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut list = self.tasks.list();
        list.tasks.remove(&self.id);
        self.tasks.0.running.send_replace(list.tasks.len());
    }
}

impl Tasks {
    fn list(&self) -> MutexGuard<'_, List> {
        self.0.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enter(&self, name: &str) -> Option<Entry> {
        let mut list = self.list();
        if list.stage != Stage::Open {
            return None;
        }
        let id = list.next_id;
        list.next_id += 1;
        list.tasks.insert(id, (name.to_owned(), None));
        self.0.running.send_replace(list.tasks.len());
        Some(Entry {
            id,
            tasks: self.clone(),
        })
    }

    fn started(&self, id: u64, handle: AbortHandle) {
        let mut list = self.list();
        if list.stage == Stage::Aborted {
            drop(list);
            handle.abort();
        } else if let Some((_, slot)) = list.tasks.get_mut(&id) {
            *slot = Some(handle);
        }
    }

    /// Wait for every task to end, and from then on accept no more. What is left at the
    /// deadline is dropped, which may take up to `abort_limit` longer.
    pub(super) async fn finish(&self, deadline: Instant, abort_limit: Duration) {
        let mut running = self.0.running.subscribe();
        loop {
            let ended = async {
                let _ = running.wait_for(|running| *running == 0).await;
            };
            if timeout_at(deadline, ended).await.is_err() {
                break;
            }
            let mut list = self.list();
            // One may have started since.
            if list.tasks.is_empty() {
                list.stage = Stage::Finished;
                return;
            }
        }

        let (names, handles): (Vec<_>, Vec<_>) = {
            let mut list = self.list();
            list.stage = Stage::Aborted;
            let tasks = list.tasks.values_mut();
            tasks
                .map(|(name, handle)| (name.clone(), mem::take(handle)))
                .unzip()
        };
        if names.is_empty() {
            return;
        }
        // Counted, since there may be thousands of one kind.
        let mut counts = BTreeMap::<_, usize>::new();
        for name in names {
            *counts.entry(name).or_default() += 1;
        }
        tracing::warn!(tasks = ?counts, "tasks did not finish in time, dropping them");
        handles.into_iter().flatten().for_each(|task| task.abort());
        let dropped = running.wait_for(|running| *running == 0);
        if timeout(ABORT_WAIT.min(abort_limit), dropped).await.is_err() {
            tracing::error!("a task is blocking its thread and could not be dropped");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::ShutdownTimings;

    #[tokio::test]
    async fn the_list_does_not_grow_with_finished_tasks() {
        let shutdown = Shutdown::new(ShutdownTimings::default());
        for _ in 0..1000 {
            shutdown.spawn("short", |_| async {});
            shutdown.spawn("panics", |_| async { panic!("expected") });
        }
        let mut running = shutdown.tasks().0.running.subscribe();
        running.wait_for(|running| *running == 0).await.unwrap();
        assert!(shutdown.tasks().list().tasks.is_empty());
    }

    #[tokio::test]
    async fn a_task_knows_the_request_that_started_it() {
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let (send, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let start = |shutdown: &Shutdown| {
            let send = send.clone();
            shutdown.spawn("task", |shutdown| async move {
                // Also in a task that the task starts.
                shutdown.spawn("nested", |_| async move {
                    send.send(RequestId::current().map(|id| id.0)).unwrap();
                });
            });
        };
        RequestId("req-1".into())
            .scope(async { start(&shutdown) })
            .await;
        assert_eq!(seen.recv().await.unwrap().as_deref(), Some("req-1"));
        start(&shutdown);
        assert_eq!(seen.recv().await.unwrap(), None);
    }
}
