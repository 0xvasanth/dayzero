//! The jobs of an app, and the handler that runs each.

use std::sync::Arc;

use futures::future::BoxFuture;
use serde::de::DeserializeOwned;

use crate::clients::Clients;
use crate::clients::queue::{JobName, Queue, QueueError};
use crate::config::JobsConfig;
use crate::error::ErrorCode;
use crate::jobs::{JobMessage, Message, Worker};
use crate::runtime::Shutdown;
use crate::server::routes::{Handler, Need, Needs, WhoIsCalling, erase, left_to_the_app, missing};
use crate::{Error, Result};

/// Which handler runs which job.
///
/// ```
/// use dayzero::{Result, jobs::{Job, Jobs}, queue::JobName, storage::Storage};
///
/// const PREVIEW: JobName<i64> = JobName::new("make-preview");
///
/// async fn preview(files: Storage, Job(note): Job<i64>) -> Result<()> {
///     let picture = files.get(&format!("pictures/{note}"), 1024 * 1024).await?;
///     files.put(&format!("previews/{note}"), picture).await?;
///     Ok(())
/// }
///
/// fn jobs() -> Jobs {
///     Jobs::new().on(PREVIEW, preview)
/// }
/// ```
///
/// A handler asks for clients like that of a route, and for the content with
/// [`Job`](crate::jobs::Job). When it returns an error, the job is tried again: see [`Worker`]
/// for what a job can rely on.
#[derive(Clone, Default)]
#[must_use = "jobs do nothing until `App::jobs` gets them"]
pub struct Jobs {
    pub(super) list: Vec<Entry>,
}

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) name: &'static str,
    needs: Needs,
    pub(super) run: Run,
}

type Run = Arc<dyn Fn(JobMessage, Clients) -> BoxFuture<'static, Result<()>> + Send + Sync>;

impl Jobs {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `handler` for every job that was sent under this name.
    pub fn on<T, Args, H>(mut self, job: JobName<T>, handler: H) -> Self
    where
        T: DeserializeOwned + Send + 'static,
        Args: 'static,
        H: Handler<Message<T>, Args, Output = Result<()>>,
    {
        let (name, handler) = (job.as_str(), erase(handler, |done: Result<()>| done));
        self.list.push(Entry {
            name,
            needs: H::needs(),
            run: Arc::new(move |message, clients| {
                let handler = Arc::clone(&handler);
                Box::pin(async move {
                    let content = message.content::<T>();
                    let content = content.map_err(|error| unreadable(name, &error))?;
                    let mut message = Message::new(content, message.tries);
                    handler.call(&mut message, &clients).await
                })
            }),
        });
        self
    }

    /// Add the jobs of another part of the app.
    pub fn and(mut self, other: Self) -> Self {
        self.list.extend(other.list);
        self
    }

    /// The names of the jobs, in the order they were added.
    pub fn names(&self) -> Vec<&'static str> {
        self.list.iter().map(|entry| entry.name).collect()
    }

    /// What each job asks for, and the queue that all of them wait in.
    pub(crate) fn needs(&self) -> Vec<(String, Needs)> {
        let jobs = self.list.iter().map(|entry| {
            let mut needs = entry.needs.clone();
            needs.client::<Queue>("queue");
            (format!("job `{}`", entry.name), needs)
        });
        jobs.collect()
    }

    /// What is wrong with the list itself. Two handlers for one job would each get only some of
    /// its messages.
    pub(crate) fn mistakes(&self) -> Vec<String> {
        let names = self.names();
        let twice = names.iter().enumerate().filter(|(at, name)| {
            let seen_before = names[..*at].iter().filter(|before| before == name).count();
            seen_before == 1
        });
        twice
            .map(|(_, name)| format!("job `{name}` is in the list twice"))
            .collect()
    }

    /// Take and run these jobs until `shutdown` begins. `App` does this by itself, so it is for an
    /// app that keeps its own `main`.
    ///
    /// The jobs run in the background, so this returns at once. It fails if one of them asks for
    /// something that is not in `clients`, and names everything that is missing. On SQS every job
    /// needs queues of its own: [`Queue::check`] says which do not exist.
    ///
    /// ```no_run
    /// use dayzero::config::Config;
    /// use dayzero::runtime::{Shutdown, ShutdownTimings};
    /// use dayzero::{Clients, Error, jobs::Jobs, queue::Queue};
    ///
    /// async fn work(jobs: Jobs) -> dayzero::Result<()> {
    ///     let config = Config::load("notes")?;
    ///     let shutdown = Shutdown::on_signal(ShutdownTimings::from(&config))?;
    ///     let mut clients = Clients::connect(&config).await?;
    ///     // For routes and jobs that ask for it, and for live events.
    ///     clients.insert(shutdown.clone());
    ///     // Without a queue there is nothing to check, and `start` names what is missing.
    ///     if let Some(queue) = clients.try_get::<Queue>() {
    ///         let checked = queue.check(&jobs.names()).await;
    ///         checked.map_err(|error| Error::start(error.to_string()))?;
    ///     }
    ///     jobs.start(&clients, &config.jobs, &shutdown)?;
    ///     shutdown.triggered().await;
    ///     // Waits for the jobs that still run.
    ///     shutdown.run_cleanup().await;
    ///     Ok(())
    /// }
    /// ```
    pub fn start(&self, clients: &Clients, config: &JobsConfig, shutdown: &Shutdown) -> Result<()> {
        let mistakes = self.missing_in(clients);
        if !mistakes.is_empty() {
            return Err(Error::start(mistakes.join("\n")));
        }
        for entry in &self.list {
            let worker = Worker::new(clients.get()?, entry.name, config);
            let worker = worker.map_err(|error| Error::start(error.to_string()))?;
            let (run, clients) = (Arc::clone(&entry.run), clients.clone());
            shutdown.spawn(format!("job {}", entry.name), move |shutdown| async move {
                let work = move |message| run(message, clients.clone());
                worker.run(&shutdown, work).await;
            });
        }
        Ok(())
    }

    /// Everything that keeps these jobs from running with `clients`.
    fn missing_in(&self, clients: &Clients) -> Vec<String> {
        let has = |need: &Need| clients.has(need.own, need.kind, need.name);
        let caller = clients.try_get::<WhoIsCalling>().is_some();
        let mut mistakes = self.mistakes();
        let jobs = self.needs();
        for (job, needs) in &jobs {
            mistakes.extend(missing(job, needs, caller, has));
        }
        mistakes.extend(left_to_the_app(&jobs, has));
        mistakes
    }
}

/// Nobody outside reads the errors of a job, so this one says what is wrong. It does not quote
/// the content.
pub(super) fn unreadable(job: &str, error: &QueueError) -> Error {
    let message = format!("job `{job}`: {error}");
    Error::new(ErrorCode::InternalServerError, message)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;
    use crate::clients::queue::MemoryQueue;
    use crate::context::RequestId;
    use crate::jobs::{Attempt, Job};
    use crate::runtime::ShutdownTimings;
    use crate::server::routes::State;

    const GREET: JobName<String> = JobName::new("greet");
    const COUNT_DOWN: JobName<u8> = JobName::new("count-down");

    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Vec<String>>>);

    async fn greet(State(seen): State<Seen>, Job(name): Job<String>) -> Result<()> {
        let request = RequestId::current().map(|RequestId(id)| id);
        let line = format!("{name} for {}", request.unwrap_or_default());
        seen.0.lock().unwrap().push(line);
        Ok(())
    }

    /// Sends itself, and then a job that stands before it in the list.
    async fn count_down(queue: Queue, Job(left): Job<u8>) -> Result<()> {
        match left {
            0 => queue.send(GREET, "done".into()).await,
            13 => Err(Error::not_found("thirteen")),
            _ => queue.send(COUNT_DOWN, left - 1).await,
        }
    }

    fn clients() -> (Clients, Queue, Seen) {
        let (queue, seen) = (Queue::new(MemoryQueue::new()), Seen::default());
        let mut clients = Clients::default();
        clients.insert(queue.clone());
        clients.insert(seen.clone());
        (clients, queue, seen)
    }

    fn jobs() -> Jobs {
        Jobs::new()
            .on(GREET, greet)
            .and(Jobs::new().on(COUNT_DOWN, count_down))
    }

    #[tokio::test]
    async fn each_job_reaches_its_handler_until_the_app_stops() {
        let (clients, queue, seen) = clients();
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let config = JobsConfig::default();
        jobs().start(&clients, &config, &shutdown).unwrap();
        let send = queue.send(GREET, "Ann".into());
        RequestId("req-7".into()).scope(send).await.unwrap();
        let arrived = async {
            while seen.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap();
        assert_eq!(*seen.0.lock().unwrap(), ["Ann for req-7"]);
        shutdown.trigger();
        shutdown.run_cleanup().await;
    }

    /// The first tries fail, one for the content and one for the error of the handler.
    #[tokio::test]
    async fn a_failed_job_and_one_that_cannot_be_read_are_tried_again() {
        async fn second_time(State(seen): State<Seen>, Attempt(attempt): Attempt) -> Result<()> {
            seen.0.lock().unwrap().push(attempt.to_string());
            match attempt {
                1 => Err(Error::not_found("note")),
                _ => Ok(()),
            }
        }
        let (clients, queue, seen) = clients();
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let config = JobsConfig {
            tries: 2,
            first_pause_secs: 0,
            ..JobsConfig::default()
        };
        let as_number: JobName<u8> = JobName::new("greet");
        let jobs = Jobs::new()
            .on(COUNT_DOWN, second_time)
            .on(as_number, async |_: Job<u8>| Ok(()));
        jobs.start(&clients, &config, &shutdown).unwrap();
        queue.send(COUNT_DOWN, 1).await.unwrap();
        queue.send(GREET, "not a number".into()).await.unwrap();
        let settled = async {
            while seen.0.lock().unwrap().len() < 2 || queue.failed("greet").await.unwrap() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), settled)
            .await
            .unwrap();
        assert_eq!(*seen.0.lock().unwrap(), ["1", "2"]);
        assert_eq!(queue.failed("count-down").await.unwrap(), 0);
        shutdown.trigger();
        shutdown.run_cleanup().await;
    }

    /// An app with its own `main` has no other check before the first job arrives.
    #[tokio::test]
    async fn jobs_that_miss_something_do_not_start() {
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let jobs = jobs().on(GREET, greet);
        let started = jobs.start(&Clients::default(), &JobsConfig::default(), &shutdown);
        let error = started.unwrap_err().to_string();
        for expected in [
            "job `greet` is in the list twice",
            "job `greet` asks for `State<Seen>`",
            "job `count-down` needs `Queue`",
        ] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn the_start_check_learns_about_the_queue_and_about_a_job_with_two_handlers() {
        let needs = jobs().needs();
        assert_eq!(needs[0].0, "job `greet`");
        let asked: Vec<_> = needs[0]
            .1
            .list
            .iter()
            .map(|need| need.what.as_str())
            .collect();
        assert_eq!(asked, ["State<Seen>", "Queue"]);
        assert!(jobs().mistakes().is_empty());
        let three = jobs().on(GREET, greet).on(GREET, greet);
        assert_eq!(three.mistakes(), ["job `greet` is in the list twice"]);
    }
}
