//! A queue inside the program, for tests and first steps.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use tokio::{
    sync::Notify,
    time::{Instant, sleep_until},
};

use crate::clients::queue::{LeasedJob, QueueError, QueueProvider};
use crate::config::checks::LONGEST_SECS;
use crate::types::random_id;

/// A queue inside the program, for tests and first steps.
///
/// Production refuses it: its jobs are gone when the program ends, and no other copy of the app
/// sees them. It follows Tokio's paused clock, so a test need not wait out a pause.
#[derive(Default)]
pub struct MemoryQueue {
    queues: Mutex<HashMap<String, JobQueue>>,
    /// Wakes those who wait for a job whenever one may be due earlier than before.
    changed: Notify,
}

/// The jobs of one name.
#[derive(Default)]
struct JobQueue {
    jobs: Vec<Job>,
    failed: Vec<Job>,
}

struct Job {
    id: String,
    text: String,
    tries: u32,
    /// When it may be handed out: at once, or at the end of a lease or a pause.
    due: Instant,
    /// The receipt of the last try.
    receipt: String,
}

impl MemoryQueue {
    /// An empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    fn with<T>(&self, job: &str, act: impl FnOnce(&mut JobQueue) -> T) -> T {
        let mut queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        act(queues.entry(job.to_owned()).or_default())
    }

    fn take(&self, job: &str, max: usize, lease: Duration) -> Vec<LeasedJob> {
        let now = Instant::now();
        self.with(job, |queue| {
            let mut due: Vec<_> = queue.jobs.iter_mut().filter(|job| job.due <= now).collect();
            due.sort_by_key(|job| job.due);
            due.truncate(max);
            due.into_iter()
                .map(|job| {
                    job.tries += 1;
                    job.due = after(lease);
                    job.receipt = random_id();
                    LeasedJob {
                        id: job.id.clone(),
                        receipt: job.receipt.clone(),
                        text: job.text.clone(),
                        tries: job.tries,
                    }
                })
                .collect()
        })
    }

    /// When the next job may be handed out, if there is one.
    fn next_due(&self, job: &str) -> Option<Instant> {
        self.with(job, |queue| queue.jobs.iter().map(|job| job.due).min())
    }

    /// Act on a job, given its place among `jobs`, if `leased` still holds it.
    fn with_held(
        &self,
        job: &str,
        leased: &LeasedJob,
        act: impl FnOnce(&mut JobQueue, usize),
    ) -> Result<(), QueueError> {
        let now = Instant::now();
        self.with(job, |queue| {
            let held = |job: &Job| job.receipt == leased.receipt && job.due > now;
            let place = queue.jobs.iter().position(held);
            place.map(|place| act(queue, place))
        })
        .ok_or_else(|| QueueError::lease_lost(leased))
    }
}

#[async_trait]
impl QueueProvider for MemoryQueue {
    async fn send(&self, job: &str, id: &str, text: &str) -> Result<(), QueueError> {
        let new = Job {
            id: id.to_owned(),
            text: text.to_owned(),
            tries: 0,
            due: Instant::now(),
            receipt: String::new(),
        };
        self.with(job, |queue| queue.jobs.push(new));
        self.changed.notify_waiters();
        Ok(())
    }

    async fn receive(
        &self,
        job: &str,
        max: usize,
        wait: Duration,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError> {
        if max == 0 {
            return Ok(Vec::new());
        }
        let end = after(wait);
        loop {
            // Before looking, so that a job sent in between is not missed.
            let changed = self.changed.notified();
            let jobs = self.take(job, max, lease);
            if !jobs.is_empty() || Instant::now() >= end {
                return Ok(jobs);
            }
            let next = self.next_due(job).map_or(end, |due| due.min(end));
            tokio::select! {
                () = changed => {}
                () = sleep_until(next) => {}
            }
        }
    }

    async fn extend(
        &self,
        job: &str,
        leased: &LeasedJob,
        lease: Duration,
    ) -> Result<Duration, QueueError> {
        self.with_held(job, leased, |queue, place| {
            queue.jobs[place].due = after(lease);
        })?;
        self.changed.notify_waiters();
        Ok(lease)
    }

    async fn finish(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        self.with_held(job, leased, |queue, place| {
            queue.jobs.remove(place);
        })
    }

    async fn fail(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        self.with_held(job, leased, |queue, place| {
            let failed = queue.jobs.remove(place);
            queue.failed.push(failed);
        })
    }

    async fn failed(&self, job: &str) -> Result<u64, QueueError> {
        Ok(self.with(job, |queue| queue.failed.len() as u64))
    }

    async fn retry_failed(&self, job: &str) -> Result<u64, QueueError> {
        let count = self.with(job, |queue| {
            let count = queue.failed.len() as u64;
            queue.jobs.extend(queue.failed.drain(..).map(|job| Job {
                tries: 0,
                due: Instant::now(),
                ..job
            }));
            count
        });
        self.changed.notify_waiters();
        Ok(count)
    }

    async fn check(&self, _jobs: &[&str]) -> Result<(), QueueError> {
        Ok(())
    }

    async fn ping(&self) -> Result<(), QueueError> {
        Ok(())
    }
}

fn after(time: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(time)
        .unwrap_or(now + Duration::from_secs(LONGEST_SECS))
}
