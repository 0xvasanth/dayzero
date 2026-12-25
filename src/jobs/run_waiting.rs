//! Running the jobs inside a test, which wants to see an error instead of another try.

use std::sync::Arc;
use std::time::Duration;

use tokio::task::yield_now;
use tracing::Instrument;

use crate::clients::Clients;
use crate::clients::queue::{LeasedJob, Queue, QueueError};
use crate::jobs::held::on_behalf;
use crate::jobs::table::{Entry, unreadable};
use crate::jobs::{JobMessage, Jobs};
use crate::{Error, Result};

/// More jobs than a test sends. A job that sends itself again would go on for ever.
const MOST: usize = 10_000;
/// Longer than a job in a test takes.
const LEASE: Duration = Duration::from_secs(60);

impl Jobs {
    /// Run every job that waits now, and those that they send, until none is left. Returns how
    /// many ran.
    ///
    /// The first error ends it, and that job is then among the failed ones.
    pub(crate) async fn run_waiting(&self, clients: &Clients) -> Result<usize> {
        let queue: Queue = clients.get()?;
        let mut ran = 0;
        loop {
            let before = ran;
            for entry in &self.list {
                while let Some(leased) = take_one(&queue, entry.name).await? {
                    if ran == MOST {
                        return Err(endless(entry.name));
                    }
                    run_once(entry, &queue, &leased, clients).await?;
                    ran += 1;
                }
            }
            if ran == before {
                return Ok(ran);
            }
        }
    }
}

async fn take_one(queue: &Queue, job: &str) -> Result<Option<LeasedJob>> {
    // Neither the queue in memory nor the job may have to wait for anything, and a time limit
    // around all of this needs a moment to act.
    yield_now().await;
    let waiting = queue.provider().receive(job, 1, Duration::ZERO, LEASE);
    Ok(waiting.await?.pop())
}

async fn run_once(
    entry: &Entry,
    queue: &Queue,
    leased: &LeasedJob,
    clients: &Clients,
) -> Result<()> {
    let span = tracing::error_span!("job", job = entry.name, id = leased.id);
    let work = async {
        let message = JobMessage::read(leased);
        let message = message.map_err(|e| unreadable(entry.name, &QueueError::Content(e)))?;
        let run = Arc::new(|message| (entry.run)(message, clients.clone()));
        on_behalf(message, run).await
    };
    let outcome = work.instrument(span).await;
    match &outcome {
        Ok(()) => queue.provider().finish(entry.name, leased).await?,
        // Why the job failed matters more than this.
        Err(_) => drop(queue.provider().fail(entry.name, leased).await),
    }
    outcome
}

fn endless(job: &str) -> Error {
    Error::start(format!(
        "{MOST} jobs ran, and another `{job}` waits: a job that always sends another one never \
         comes to an end, so a test has to stop it, for example by the content it sends"
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::clients::queue::{JobName, MemoryQueue};
    use crate::jobs::Job;
    use crate::server::routes::State;

    const GREET: JobName<String> = JobName::new("greet");
    const COUNT_DOWN: JobName<u8> = JobName::new("count-down");

    #[derive(Clone, Default)]
    struct Greeted(Arc<Mutex<Vec<String>>>);

    async fn greet(State(greeted): State<Greeted>, Job(name): Job<String>) -> Result<()> {
        greeted.0.lock().unwrap().push(name);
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

    fn jobs() -> Jobs {
        Jobs::new().on(GREET, greet).on(COUNT_DOWN, count_down)
    }

    fn clients() -> (Clients, Queue, Greeted) {
        let (queue, greeted) = (Queue::new(MemoryQueue::new()), Greeted::default());
        let mut clients = Clients::default();
        clients.insert(queue.clone());
        clients.insert(greeted.clone());
        (clients, queue, greeted)
    }

    #[tokio::test]
    async fn it_also_runs_what_the_jobs_send() {
        let (clients, queue, greeted) = clients();
        assert_eq!(jobs().run_waiting(&clients).await.unwrap(), 0);
        queue.send(COUNT_DOWN, 2).await.unwrap();
        // 2, 1, 0 and then the greeting.
        assert_eq!(jobs().run_waiting(&clients).await.unwrap(), 4);
        assert_eq!(*greeted.0.lock().unwrap(), ["done"]);
    }

    #[tokio::test]
    async fn the_first_error_ends_it_and_the_others_can_go_on() {
        let (clients, queue, greeted) = clients();
        queue.send(COUNT_DOWN, 13).await.unwrap();
        queue.send(COUNT_DOWN, 0).await.unwrap();
        let error = jobs().run_waiting(&clients).await.unwrap_err();
        assert_eq!(
            (error.status, error.message.as_str()),
            (404, "thirteen not found")
        );
        assert_eq!(queue.failed("count-down").await.unwrap(), 1);
        assert_eq!(jobs().run_waiting(&clients).await.unwrap(), 2);
        assert_eq!(*greeted.0.lock().unwrap(), ["done"]);
    }

    #[tokio::test]
    async fn a_job_that_sends_itself_for_ever_is_an_error_that_names_it() {
        const TICK: JobName<()> = JobName::new("tick");
        async fn tick(queue: Queue) -> Result<()> {
            queue.send(TICK, ()).await
        }
        let (clients, queue, _) = clients();
        queue.send(TICK, ()).await.unwrap();
        let ticking = Jobs::new().on(TICK, tick);
        let limit = tokio::time::timeout(Duration::from_secs(20), ticking.run_waiting(&clients));
        let error = limit.await.unwrap().unwrap_err().to_string();
        assert!(error.contains("another `tick` waits"), "{error}");
    }

    #[tokio::test]
    async fn content_that_does_not_fit_is_named_but_not_quoted() {
        let (clients, queue, _) = clients();
        let as_text: JobName<String> = JobName::new("count-down");
        queue.send(as_text, "secret".into()).await.unwrap();
        let error = jobs().run_waiting(&clients).await.unwrap_err().to_string();
        assert!(error.contains("job `count-down`"), "{error}");
        assert!(error.contains("does not fit"), "{error}");
        assert!(!error.contains("secret"), "{error}");
        assert_eq!(queue.failed("count-down").await.unwrap(), 1);
    }
}
