//! One job, while this copy of the app holds it.

use std::{fmt::Display, future::Future, sync::Arc};

use futures::TryFutureExt;
use tokio::time::{Instant, sleep, sleep_until, timeout_at};
use tracing::Instrument;

use crate::clients::queue::{LeasedJob, QueueError};
use crate::context::RequestId;
use crate::jobs::message::JobMessage;
use crate::jobs::worker::{RECONNECT, Worker};
use crate::runtime::add;
use crate::runtime::attempt::{log_failure, run_apart};

pub(super) struct Held<'a> {
    pub(super) worker: &'a Worker,
    pub(super) leased: LeasedJob,
    /// From then on another copy may take the job, unless the lease is renewed before.
    pub(super) lease_end: Instant,
}

impl Held<'_> {
    /// Run the job and tell the queue how it went. All its log lines carry its name, its id, the
    /// try and the request that sent it.
    pub(super) async fn run<F, Fut, E>(self, work: &Arc<F>)
    where
        F: Fn(JobMessage) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display + 'static,
    {
        let message = JobMessage::read(&self.leased);
        let known = message.as_ref().ok();
        let span = tracing::error_span!(
            "job",
            job = self.worker.job,
            id = known.map_or(&self.leased.id, |message| &message.id),
            tries = self.leased.tries,
            request_id = known.and_then(|message| message.request_id.as_deref()),
        );
        self.run_and_settle(message, work).instrument(span).await;
    }

    async fn run_and_settle<F, Fut, E>(mut self, message: Result<JobMessage, String>, work: &Arc<F>)
    where
        F: Fn(JobMessage) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display + 'static,
    {
        let outcome = match message {
            // Its last try never came to an end: the program died, or could not reach the queue.
            _ if self.leased.tries > self.worker.tries => Err("the last try was cut short".into()),
            Err(unreadable) => Err(unreadable),
            Ok(message) => {
                let start = Instant::now();
                let work = run_apart(on_behalf(message, Arc::clone(work)).in_current_span());
                tokio::select! {
                    outcome = work => outcome.map(|()| start.elapsed()),
                    () = self.keep_lease() => {
                        tracing::error!(
                            "the lease of the job was lost, so it was stopped: another copy of the \
                             app may be running it"
                        );
                        return;
                    }
                }
            }
        };
        match outcome {
            Ok(took) => {
                let latency_ms = took.as_secs_f64() * 1000.0;
                tracing::info!(latency_ms, "job completed");
                self.finish().await;
            }
            Err(error) if self.leased.tries >= self.worker.tries => self.give_up(&error).await,
            Err(error) => self.pause(&error).await,
        }
    }

    /// Renew the lease again and again. Returns once it is lost.
    async fn keep_lease(&mut self) {
        let (queue, lease) = (self.worker.queue.provider(), self.worker.lease);
        let mut wait = lease / 3;
        loop {
            // Not even an error that is there at once may let the job run past its lease.
            let asked = add(Instant::now(), wait).min(self.lease_end);
            sleep_until(asked).await;
            if asked == self.lease_end {
                return;
            }
            let renewal = queue.extend(&self.worker.job, &self.leased, lease);
            match timeout_at(self.lease_end, renewal).await {
                Ok(Ok(lasts)) => {
                    self.lease_end = add(asked, lasts);
                    wait = lease / 3;
                }
                Ok(Err(QueueError::LeaseLost(_))) | Err(_) => return,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "could not renew the lease of the job, trying again");
                    wait = lease / 10;
                }
            }
        }
    }

    async fn finish(&self) {
        let queue = self.worker.queue.provider();
        let finished = self.settle(|| queue.finish(&self.worker.job, &self.leased));
        if let Err(reason) = finished.await {
            tracing::error!(
                reason,
                "the job is done but could not be removed from the queue, so it will run again"
            );
        }
    }

    async fn pause(&self, error: &str) {
        let queue = self.worker.queue.provider();
        let pause = self.worker.pauses.after(self.leased.tries);
        tracing::warn!(error, ?pause, "job failed and will be tried again");
        let paused = self.settle(|| {
            queue
                .extend(&self.worker.job, &self.leased, pause)
                .map_ok(drop)
        });
        if let Err(reason) = paused.await {
            tracing::warn!(
                reason,
                "the pause was not set, so the next try starts early"
            );
        }
    }

    async fn give_up(&self, error: &str) {
        let queue = self.worker.queue.provider();
        let moved = self.settle(|| queue.fail(&self.worker.job, &self.leased));
        if let Err(reason) = moved.await {
            tracing::error!(
                error,
                reason,
                "job failed for the last time but could not be moved to the failed jobs, trying \
                 again when its lease ends"
            );
            return;
        }
        tracing::error!(
            error,
            "job failed for the last time and was moved to the failed jobs"
        );
        #[cfg(feature = "metrics")]
        metrics::counter!("jobs_failed_total", "job" => self.worker.job.clone()).increment(1);
    }

    /// Tell the queue how the job went, again and again while the lease holds.
    async fn settle<F, Fut>(&self, call: F) -> Result<(), String>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<(), QueueError>>,
    {
        let settled = async {
            let mut failures = 0;
            loop {
                match call().await {
                    Err(QueueError::Unavailable(_)) => {
                        failures += 1;
                        // The usual pause can be longer than what is left of the lease.
                        sleep(RECONNECT.after(failures).min(self.worker.lease / 10)).await;
                    }
                    // The lease still holds, so nobody else took the job. An earlier call did the
                    // work, and only its answer was lost.
                    Err(QueueError::LeaseLost(_)) if failures > 0 => return Ok(()),
                    result => return result.map_err(|error| error.to_string()),
                }
            }
        };
        let late = |_| Err("the queue did not answer before the lease ended".into());
        timeout_at(self.lease_end, settled)
            .await
            .unwrap_or_else(late)
    }
}

/// Run the job on behalf of the request that sent it, so that what it calls and sends names the
/// same request.
pub(super) async fn on_behalf<F, Fut, E>(message: JobMessage, work: Arc<F>) -> Result<(), E>
where
    F: Fn(JobMessage) -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: 'static,
{
    let request = message.request_id.clone().map(RequestId);
    let work = async { log_failure(work(message).await) };
    match request {
        Some(id) => id.scope(work).await,
        None => work.await,
    }
}
