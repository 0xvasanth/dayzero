//! The loop that runs jobs, on the queue in memory with a paused clock.

#[path = "support/clients/mod.rs"]
mod common;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use common::Logs;
use dayzero::config::JobsConfig;
use dayzero::context::RequestId;
use dayzero::jobs::{JobMessage, Worker};
use dayzero::queue::{JobName, LeasedJob, MemoryQueue, Queue, QueueError, QueueProvider};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, timeout},
};

const WORK: JobName<String> = JobName::new("work");
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn queue() -> (Queue, Arc<dyn QueueProvider>) {
    let provider: Arc<dyn QueueProvider> = Arc::new(MemoryQueue::new());
    (Queue::from(provider.clone()), provider)
}

fn shutdown() -> Shutdown {
    Shutdown::new(ShutdownTimings::default())
}

fn worker(queue: &Queue, config: &JobsConfig) -> Worker {
    Worker::new(queue.clone(), WORK.as_str(), config).unwrap()
}

fn tries(tries: u32) -> JobsConfig {
    JobsConfig {
        tries,
        ..JobsConfig::default()
    }
}

/// How many jobs are left, whether they wait, pause or are held by a worker that is gone.
async fn left(provider: &dyn QueueProvider) -> usize {
    sleep(DAY).await;
    let received = provider.receive(WORK.as_str(), 100, Duration::ZERO, DAY);
    received.await.unwrap().len()
}

#[tokio::test(start_paused = true)]
async fn jobs_run_side_by_side_up_to_the_limit_and_are_then_gone() {
    let ((queue, provider), shutdown) = (queue(), shutdown());
    for n in 0..20 {
        queue.send(WORK, n.to_string()).await.unwrap();
    }
    let (busy, most, done) = <(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>)>::default();
    let (highest, finished, stop) = (Arc::clone(&most), Arc::clone(&done), shutdown.clone());
    let config = JobsConfig {
        concurrency: 4,
        ..JobsConfig::default()
    };
    let work = move |message: JobMessage| {
        let (busy, highest) = (Arc::clone(&busy), Arc::clone(&highest));
        let (finished, stop) = (Arc::clone(&finished), stop.clone());
        async move {
            assert_eq!(message.tries, 1);
            highest.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            sleep(Duration::from_millis(100)).await;
            busy.fetch_sub(1, Ordering::SeqCst);
            if finished.fetch_add(1, Ordering::SeqCst) == 19 {
                stop.trigger();
            }
            Ok::<_, String>(())
        }
    };
    worker(&queue, &config).run(&shutdown, work).await;
    assert_eq!(done.load(Ordering::SeqCst), 20);
    assert_eq!(most.load(Ordering::SeqCst), 4);
    assert_eq!(left(&*provider).await, 0);
}

/// An error, a panic, content of the wrong type and text that is no job at all.
#[tokio::test(start_paused = true)]
async fn every_kind_of_failure_is_tried_again_after_growing_pauses() {
    const NUMBER: JobName<u32> = JobName::new("work");
    let ((queue, provider), shutdown) = (queue(), shutdown());
    queue.send(WORK, "error".into()).await.unwrap();
    queue.send(WORK, "panic".into()).await.unwrap();
    queue.send(NUMBER, 7).await.unwrap();
    provider.send("work", "x", "not a job").await.unwrap();

    let (log, mut seen) = mpsc::unbounded_channel();
    let work = move |message: JobMessage| {
        let log = log.clone();
        async move {
            let content: String = message.content().map_err(|error| error.to_string())?;
            log.send((content.clone(), message.tries, Instant::now()))
                .unwrap();
            assert!(content != "panic", "boom");
            Err::<(), _>("refused".to_owned())
        }
    };
    let config = JobsConfig {
        first_pause_secs: 100,
        ..tries(3)
    };
    let (stop, looping) = (shutdown.clone(), worker(&queue, &config));
    let run = tokio::spawn(async move { looping.run(&stop, work).await });
    sleep(Duration::from_secs(1000)).await;
    shutdown.trigger();
    run.await.unwrap();

    let mut all = Vec::new();
    while let Ok(item) = seen.try_recv() {
        all.push(item);
    }
    for content in ["error", "panic"] {
        let runs: Vec<_> = all.iter().filter(|(c, ..)| c == content).collect();
        assert_eq!(runs.iter().map(|run| run.1).collect::<Vec<_>>(), [1, 2, 3]);
        let first = (runs[1].2 - runs[0].2).as_secs();
        let second = (runs[2].2 - runs[1].2).as_secs();
        assert!((50..=101).contains(&first), "{first}");
        assert!((100..=201).contains(&second), "{second}");
    }
    assert_eq!(all.len(), 6);
    assert_eq!(queue.failed("work").await.unwrap(), 4);
    assert_eq!(left(&*provider).await, 0);
}

/// The promise that a provider may be down for a while.
#[tokio::test(start_paused = true)]
async fn by_default_a_failing_job_is_tried_for_about_an_hour() {
    let ((queue, _), shutdown) = (queue(), shutdown());
    queue.send(WORK, "x".into()).await.unwrap();
    let (count, last) = (Arc::new(AtomicU32::new(0)), Arc::new(Mutex::new(None)));
    let (tries, latest) = (Arc::clone(&count), Arc::clone(&last));
    let started = Instant::now();
    let work = move |_| {
        tries.fetch_add(1, Ordering::SeqCst);
        *latest.lock().unwrap() = Some(Instant::now());
        async { Err::<(), _>("down") }
    };
    let (stop, looping) = (shutdown.clone(), worker(&queue, &JobsConfig::default()));
    let run = tokio::spawn(async move { looping.run(&stop, work).await });
    sleep(Duration::from_secs(2 * 60 * 60)).await;
    shutdown.trigger();
    run.await.unwrap();

    assert_eq!(count.load(Ordering::SeqCst), 13);
    let minutes = (last.lock().unwrap().unwrap() - started).as_secs() / 60;
    assert!((40..=82).contains(&minutes), "{minutes} minutes");
    assert_eq!(queue.failed("work").await.unwrap(), 1);
}

/// Whoever wants short pauses sets only this one, and the first pause is longer by default.
#[tokio::test(start_paused = true)]
async fn no_pause_is_longer_than_the_longest_one() {
    let ((queue, _), shutdown) = (queue(), shutdown());
    queue.send(WORK, "x".into()).await.unwrap();
    let config = JobsConfig {
        longest_pause_secs: 1,
        ..tries(4)
    };
    let (log, mut began) = mpsc::unbounded_channel();
    let (stop, looping) = (shutdown.clone(), worker(&queue, &config));
    let run = tokio::spawn(async move {
        let work = move |_| {
            log.send(Instant::now()).unwrap();
            async { Err::<(), _>("down") }
        };
        looping.run(&stop, work).await;
    });
    let mut times = Vec::new();
    for _ in 0..4 {
        times.push(began.recv().await.unwrap());
    }
    shutdown.trigger();
    run.await.unwrap();
    for pair in times.windows(2) {
        let pause = pair[1] - pair[0];
        assert!(pause <= Duration::from_millis(1100), "{pause:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_job_that_waits_for_its_next_try_leaves_its_place_to_others() {
    let ((queue, _), shutdown) = (queue(), shutdown());
    queue.send(WORK, "failing".into()).await.unwrap();
    queue.send(WORK, "good".into()).await.unwrap();
    let config = JobsConfig {
        concurrency: 1,
        first_pause_secs: 600,
        ..JobsConfig::default()
    };
    let (stop, started) = (shutdown.clone(), Instant::now());
    let work = move |message: JobMessage| {
        let stop = stop.clone();
        async move {
            if message.content::<String>().unwrap() == "failing" {
                return Err("no");
            }
            stop.trigger();
            Ok(())
        }
    };
    worker(&queue, &config).run(&shutdown, work).await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn giving_up_is_logged_with_everything_but_the_content() {
    let (logs, _guard) = Logs::capture();
    let ((queue, _), shutdown) = (queue(), shutdown());
    let sending = queue.send(WORK, "hunter2".into());
    RequestId("req-7".into()).scope(sending).await.unwrap();
    let work = |message: JobMessage| async move {
        // An app that logs what it got must not reveal the content by accident either.
        tracing::info!(?message, "running");
        message
            .content::<u32>()
            .map(drop)
            .map_err(|error| error.to_string())
    };
    let (stop, looping) = (shutdown.clone(), worker(&queue, &tries(2)));
    let run = tokio::spawn(async move { looping.run(&stop, work).await });
    sleep(Duration::from_secs(60)).await;
    shutdown.trigger();
    run.await.unwrap();

    let logs = logs.text();
    assert!(!logs.contains("hunter2"), "{logs}");
    let line = |level: &str| {
        let mut lines = logs.lines().filter(|line| line.contains(level));
        let line = lines.next().unwrap_or_else(|| panic!("no {level}: {logs}"));
        assert!(lines.next().is_none(), "one line expected: {logs}");
        line
    };
    for (level, tries) in [("WARN", "tries=1"), ("ERROR", "tries=2")] {
        let line = line(level);
        for part in ["job=\"work\"", tries, "request_id=\"req-7\"", "shape"] {
            assert!(line.contains(part), "{part} is missing: {line}");
        }
    }
    assert!(line("ERROR").contains("moved to the failed jobs"));
}

/// Otherwise nobody could see that a job ran, nor how long it takes.
#[tokio::test(start_paused = true)]
async fn a_job_that_is_done_leaves_one_line_with_how_long_it_took() {
    let (logs, _guard) = Logs::capture();
    let ((queue, _), shutdown) = (queue(), shutdown());
    queue.send(WORK, "x".into()).await.unwrap();
    let stop = shutdown.clone();
    let work = move |_| {
        let stop = stop.clone();
        async move {
            sleep(Duration::from_millis(1500)).await;
            stop.trigger();
            Ok::<_, String>(())
        }
    };
    let looping = worker(&queue, &JobsConfig::default());
    looping.run(&shutdown, work).await;
    let logs = logs.text();
    let lines: Vec<_> = logs
        .lines()
        .filter(|line| line.contains("job completed"))
        .collect();
    let [line] = lines[..] else {
        panic!("one line expected: {logs}");
    };
    for part in ["INFO", "job=\"work\"", "tries=1", "latency_ms=1500"] {
        assert!(line.contains(part), "{part} is missing: {line}");
    }
}

/// Only this test installs the recorder, which a process has one of. The answer for one of the
/// two jobs is lost, and it is among the failed ones all the same.
#[cfg(feature = "metrics")]
#[tokio::test(start_paused = true)]
async fn jobs_that_failed_for_good_are_counted() {
    const COUNTED: JobName<()> = JobName::new("counted");
    let metrics = dayzero::metrics::Metrics::install(&Default::default()).unwrap();
    let shutdown = shutdown();
    let queue = Queue::new(Flaky {
        lost_answers: AtomicU32::new(1),
        ..Flaky::default()
    });
    for _ in 0..2 {
        queue.send(COUNTED, ()).await.unwrap();
    }
    let looping = Worker::new(queue, COUNTED.as_str(), &tries(2)).unwrap();
    let stop = shutdown.clone();
    let run = tokio::spawn(async move {
        looping.run(&stop, |_| async { Err::<(), _>("no") }).await;
    });
    sleep(Duration::from_secs(60)).await;
    shutdown.trigger();
    run.await.unwrap();
    let text = metrics.render();
    assert!(
        text.contains(r#"jobs_failed_total{job="counted"} 2"#),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_job_acts_on_behalf_of_the_request_that_sent_it() {
    const NEXT: JobName<()> = JobName::new("next");
    let ((queue, provider), shutdown) = (queue(), shutdown());
    let sending = queue.send(WORK, "x".into());
    RequestId("req-7".into()).scope(sending).await.unwrap();
    let (sender, stop) = (queue.clone(), shutdown.clone());
    let work = move |message: JobMessage| {
        let (sender, stop) = (sender.clone(), stop.clone());
        async move {
            assert_eq!(message.request_id.as_deref(), Some("req-7"));
            sender.send(NEXT, ()).await?;
            stop.trigger();
            Ok::<_, dayzero::Error>(())
        }
    };
    worker(&queue, &JobsConfig::default())
        .run(&shutdown, work)
        .await;
    let next = provider.receive("next", 1, Duration::ZERO, DAY).await;
    let next = next.unwrap().remove(0).text;
    assert!(next.contains(r#""request_id":"req-7""#), "{next}");
}

#[tokio::test(start_paused = true)]
async fn the_lease_is_kept_while_a_job_runs() {
    let ((queue, provider), shutdown) = (queue(), shutdown());
    queue.send(WORK, "slow".into()).await.unwrap();
    let count = Arc::new(AtomicU32::new(0));
    let (runs, stop) = (Arc::clone(&count), shutdown.clone());
    let work = move |_| {
        runs.fetch_add(1, Ordering::SeqCst);
        let stop = stop.clone();
        async move {
            sleep(Duration::from_secs(300)).await;
            stop.trigger();
            Ok::<_, String>(())
        }
    };
    worker(&queue, &JobsConfig::default())
        .run(&shutdown, work)
        .await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(left(&*provider).await, 0);
}

/// A job that kills its program every time must not go round for ever.
#[tokio::test(start_paused = true)]
async fn a_job_whose_last_try_was_cut_short_is_given_up() {
    let ((queue, provider), shutdown) = (queue(), shutdown());
    queue.send(WORK, "deadly".into()).await.unwrap();
    for _ in 0..2 {
        // Taken by a program that then dies.
        let lease = Duration::from_secs(1);
        let taken = provider.receive("work", 1, DAY, lease).await.unwrap();
        assert_eq!(taken.len(), 1);
        sleep(lease).await;
    }
    let ran = Arc::new(AtomicBool::new(false));
    let (running, stop) = (Arc::clone(&ran), shutdown.clone());
    let looping = worker(&queue, &tries(2));
    let run = tokio::spawn(async move {
        let work = move |_| {
            running.store(true, Ordering::SeqCst);
            async { Ok::<_, String>(()) }
        };
        looping.run(&stop, work).await;
    });
    sleep(Duration::from_secs(5)).await;
    shutdown.trigger();
    run.await.unwrap();
    assert!(!ran.load(Ordering::SeqCst), "a third try");
    assert_eq!(queue.failed("work").await.unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn shutdown_finishes_what_runs_and_takes_nothing_new() {
    let ((queue, provider), shutdown) = (queue(), shutdown());
    for _ in 0..3 {
        queue.send(WORK, "x".into()).await.unwrap();
    }
    let done = Arc::new(AtomicU32::new(0));
    let (finished, stop) = (Arc::clone(&done), shutdown.clone());
    let work = move |_| {
        let (finished, stop) = (Arc::clone(&finished), stop.clone());
        async move {
            stop.trigger();
            sleep(Duration::from_secs(20)).await;
            finished.fetch_add(1, Ordering::SeqCst);
            Ok::<_, String>(())
        }
    };
    let config = JobsConfig {
        concurrency: 1,
        ..JobsConfig::default()
    };
    worker(&queue, &config).run(&shutdown, work).await;
    assert_eq!(done.load(Ordering::SeqCst), 1);
    assert_eq!(left(&*provider).await, 2);
}

#[tokio::test(start_paused = true)]
async fn the_grace_period_ends_a_stuck_job() {
    let ((queue, provider), shutdown) = (queue(), shutdown());
    queue.send(WORK, "stuck".into()).await.unwrap();
    let (stop, started) = (shutdown.clone(), Instant::now());
    let work = move |_| {
        stop.trigger();
        std::future::pending::<Result<(), String>>()
    };
    worker(&queue, &JobsConfig::default())
        .run(&shutdown, work)
        .await;
    let (took, grace) = (started.elapsed(), ShutdownTimings::default().grace_period);
    assert!(
        took >= grace && took < grace + Duration::from_secs(1),
        "{took:?}"
    );
    assert_eq!(left(&*provider).await, 1, "it starts again elsewhere");
}

#[tokio::test(start_paused = true)]
async fn an_idle_worker_stops_soon() {
    let ((queue, _), shutdown) = (queue(), shutdown());
    let (stop, looping) = (shutdown.clone(), worker(&queue, &JobsConfig::default()));
    let run = tokio::spawn(async move {
        looping.run(&stop, |_| async { Ok::<_, String>(()) }).await;
    });
    sleep(Duration::from_secs(7)).await;
    shutdown.trigger();
    timeout(Duration::from_secs(3), run).await.unwrap().unwrap();
}

/// Fails on request, and otherwise passes calls on.
#[derive(Default)]
struct Flaky {
    inner: MemoryQueue,
    failing_receives: AtomicU32,
    failing_finishes: AtomicU32,
    /// Until when the end of a job does not reach the queue.
    no_finish_before: Option<Instant>,
    /// How often the end of a job reaches the queue, and its answer does not come back.
    lost_answers: AtomicU32,
    lose_leases: bool,
    /// How long it takes to fail when a lease should be renewed.
    failing_renewals: Option<Duration>,
    /// When every lease ends, however often it is renewed. SQS has such a limit.
    last_end: Option<Instant>,
}

fn fail(times: &AtomicU32) -> Result<(), QueueError> {
    let left = times.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    match left {
        Ok(_) => Err(QueueError::Unavailable("down".into())),
        Err(_) => Ok(()),
    }
}

#[async_trait]
impl QueueProvider for Flaky {
    async fn send(&self, job: &str, id: &str, text: &str) -> Result<(), QueueError> {
        self.inner.send(job, id, text).await
    }
    async fn receive(
        &self,
        job: &str,
        max: usize,
        wait: Duration,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError> {
        fail(&self.failing_receives)?;
        self.inner.receive(job, max, wait, lease).await
    }
    async fn extend(
        &self,
        job: &str,
        leased: &LeasedJob,
        lease: Duration,
    ) -> Result<Duration, QueueError> {
        if self.lose_leases {
            return Err(QueueError::LeaseLost("gone".into()));
        }
        if let Some(wait) = self.failing_renewals {
            if !wait.is_zero() {
                sleep(wait).await;
            }
            return Err(QueueError::Unavailable("connection refused".into()));
        }
        let left = |end: Instant| end.saturating_duration_since(Instant::now());
        let lease = self.last_end.map_or(lease, |end| lease.min(left(end)));
        self.inner.extend(job, leased, lease).await
    }
    async fn finish(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        fail(&self.failing_finishes)?;
        if self
            .no_finish_before
            .is_some_and(|end| Instant::now() < end)
        {
            return Err(QueueError::Unavailable("down".into()));
        }
        if self.lose_leases {
            return Err(QueueError::LeaseLost("gone".into()));
        }
        let done = self.inner.finish(job, leased).await;
        fail(&self.lost_answers)?;
        done
    }
    async fn fail(&self, job: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        let done = self.inner.fail(job, leased).await;
        fail(&self.lost_answers)?;
        done
    }
    async fn failed(&self, job: &str) -> Result<u64, QueueError> {
        self.inner.failed(job).await
    }
    async fn retry_failed(&self, job: &str) -> Result<u64, QueueError> {
        self.inner.retry_failed(job).await
    }
    async fn check(&self, jobs: &[&str]) -> Result<(), QueueError> {
        self.inner.check(jobs).await
    }
    async fn ping(&self) -> Result<(), QueueError> {
        self.inner.ping().await
    }
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_queue_is_tried_again() {
    let provider: Arc<dyn QueueProvider> = Arc::new(Flaky {
        failing_receives: AtomicU32::new(4),
        failing_finishes: AtomicU32::new(1),
        ..Flaky::default()
    });
    let (queue, shutdown) = (Queue::from(provider.clone()), shutdown());
    queue.send(WORK, "x".into()).await.unwrap();
    let stop = shutdown.clone();
    let work = move |_| {
        stop.trigger();
        async { Ok::<_, String>(()) }
    };
    worker(&queue, &JobsConfig::default())
        .run(&shutdown, work)
        .await;
    assert_eq!(left(&*provider).await, 0, "finishing was not repeated");
}

/// The pauses grow, and a pause past the end of the lease would leave the queue without an answer.
#[tokio::test(start_paused = true)]
async fn a_queue_that_is_back_before_the_lease_ends_still_hears_what_is_done() {
    const JOBS: u32 = 20;
    let config = JobsConfig {
        concurrency: JOBS as usize,
        ..JobsConfig::default()
    };
    let lease = Duration::from_secs(config.lease_secs);
    let queue = Queue::new(Flaky {
        no_finish_before: Some(Instant::now() + lease * 8 / 9),
        ..Flaky::default()
    });
    for _ in 0..JOBS {
        queue.send(WORK, "x".into()).await.unwrap();
    }
    let (shutdown, runs) = (shutdown(), Arc::new(AtomicU32::new(0)));
    let (stop, counted) = (shutdown.clone(), Arc::clone(&runs));
    let looping = worker(&queue, &config);
    let run = tokio::spawn(async move {
        let work = move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            async { Ok::<_, String>(()) }
        };
        looping.run(&stop, work).await;
    });
    sleep(lease * 3).await;
    shutdown.trigger();
    run.await.unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), JOBS, "some ran again");
}

/// Asked again, a queue such as Redis no longer knows the job, and says that the lease is lost.
#[tokio::test(start_paused = true)]
async fn a_lost_answer_does_not_make_the_log_deny_what_was_done() {
    for (works, says, denies) in [
        (true, "job completed", "it will run again"),
        (false, "was moved to the failed jobs", "could not be moved"),
    ] {
        let logs = logs_of_one_job(
            Flaky {
                lost_answers: AtomicU32::new(1),
                ..Flaky::default()
            },
            works,
        );
        let logs = logs.await;
        assert!(logs.contains(says) && !logs.contains(denies), "{logs}");
    }
    // Nothing was done before this answer, so another worker has the job.
    let taken = Flaky {
        lose_leases: true,
        ..Flaky::default()
    };
    let logs = logs_of_one_job(taken, true).await;
    assert!(logs.contains("it will run again"), "{logs}");
}

/// Run one job that has a single try, and return what was logged.
async fn logs_of_one_job(provider: Flaky, works: bool) -> String {
    let (logs, _guard) = Logs::capture();
    let (queue, shutdown) = (Queue::new(provider), shutdown());
    queue.send(WORK, "x".into()).await.unwrap();
    let stop = shutdown.clone();
    let work = move |_| {
        stop.trigger();
        async move { works.then_some(()).ok_or("no") }
    };
    worker(&queue, &tries(1)).run(&shutdown, work).await;
    logs.text()
}

#[tokio::test(start_paused = true)]
async fn a_job_is_stopped_when_its_lease_is_lost() {
    let queue = Queue::new(Flaky {
        lose_leases: true,
        ..Flaky::default()
    });
    queue.send(WORK, "x".into()).await.unwrap();
    let shutdown = shutdown();
    let (alive, mut dropped) = mpsc::channel::<()>(1);
    let work = move |_| {
        let alive = alive.clone();
        async move {
            sleep(Duration::from_secs(600)).await;
            drop(alive);
            Ok::<_, String>(())
        }
    };
    let (stop, started) = (shutdown.clone(), Instant::now());
    let looping = worker(&queue, &JobsConfig::default());
    let run = tokio::spawn(async move { looping.run(&stop, work).await });
    sleep(Duration::from_secs(2)).await;
    shutdown.trigger();
    run.await.unwrap();
    assert_eq!(dropped.recv().await, None);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// Another copy of the app takes the job as soon as the lease ends.
#[tokio::test(start_paused = true)]
async fn a_job_is_stopped_when_its_lease_ends_without_an_answer() {
    for wait in [Duration::ZERO, Duration::from_millis(3)] {
        let queue = Flaky {
            failing_renewals: Some(wait),
            ..Flaky::default()
        };
        let config = JobsConfig::default();
        let took = time_until_stopped(queue, &config).await;
        assert_eq!(took, Duration::from_secs(config.lease_secs), "{wait:?}");
    }
}

/// SQS takes a job back 12 hours after it handed it out. A renewal then lasts for less than the
/// worker asked for.
#[tokio::test(start_paused = true)]
async fn a_job_is_stopped_when_the_queue_does_not_renew_its_lease_any_longer() {
    const HOUR: Duration = Duration::from_secs(60 * 60);
    for lease in [Duration::from_secs(50), HOUR * 10, HOUR * 11, HOUR * 12] {
        let queue = Flaky {
            last_end: Some(Instant::now() + HOUR * 12),
            ..Flaky::default()
        };
        let config = JobsConfig {
            lease_secs: lease.as_secs(),
            ..JobsConfig::default()
        };
        assert_eq!(
            time_until_stopped(queue, &config).await,
            HOUR * 12,
            "{lease:?}"
        );
    }
}

/// Run one job that never ends by itself, and return how long the worker let it run.
async fn time_until_stopped(provider: Flaky, config: &JobsConfig) -> Duration {
    struct Ended(mpsc::UnboundedSender<Instant>);
    impl Drop for Ended {
        fn drop(&mut self) {
            self.0.send(Instant::now()).ok();
        }
    }
    let (queue, shutdown) = (Queue::new(provider), shutdown());
    queue.send(WORK, "x".into()).await.unwrap();
    let (log, mut ended) = mpsc::unbounded_channel();
    let work = move |_| {
        let ended = Ended(log.clone());
        async move {
            let _ended = ended;
            std::future::pending::<Result<(), String>>().await
        }
    };
    let (started, looping) = (Instant::now(), worker(&queue, config));
    let run = tokio::spawn(async move { looping.run(&shutdown, work).await });
    let ended = timeout(DAY, ended.recv()).await;
    run.abort();
    ended.expect("it runs on").unwrap() - started
}

/// The rest of the app takes a time that is too long for the clock as "no limit".
#[tokio::test(start_paused = true)]
async fn an_endless_grace_period_and_lease_let_a_running_job_finish() {
    let (queue, provider) = queue();
    queue.send(WORK, "x".into()).await.unwrap();
    let shutdown = Shutdown::new(ShutdownTimings {
        grace_period: Duration::MAX,
        ..Default::default()
    });
    let config = JobsConfig {
        lease_secs: u64::MAX,
        ..JobsConfig::default()
    };
    let (done, stop) = (Arc::new(AtomicBool::new(false)), shutdown.clone());
    let finished = Arc::clone(&done);
    let work = move |_| {
        let (finished, stop) = (Arc::clone(&finished), stop.clone());
        async move {
            stop.trigger();
            sleep(Duration::from_secs(600)).await;
            finished.store(true, Ordering::SeqCst);
            Ok::<_, String>(())
        }
    };
    worker(&queue, &config).run(&shutdown, work).await;
    assert!(done.load(Ordering::SeqCst), "the running job was dropped");
    assert_eq!(left(&*provider).await, 0);
}

#[test]
fn settings_are_checked() {
    for setting in ["concurrency", "tries", "lease_secs"] {
        let mut config = JobsConfig::default();
        match setting {
            "concurrency" => config.concurrency = 0,
            "tries" => config.tries = 0,
            _ => config.lease_secs = 0,
        }
        let error = Worker::new(queue().0, "work", &config).err().unwrap();
        assert!(error.to_string().contains(setting), "{error}");
    }
}
