//! What a queue promises, as tests. Every provider runs all of them.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use dayzero::config::JobsConfig;
use dayzero::jobs::{JobMessage, Worker};
use dayzero::queue::{JobName, LeasedJob, Queue, QueueError, QueueProvider};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use tokio::time::{sleep, timeout};

/// The two jobs that every provider under test has queues for.
pub const JOB: &str = "work";
pub const OTHER_JOB: &str = "other-work";

/// Fresh, empty queues for [`JOB`] and [`OTHER_JOB`].
pub struct Backend {
    pub queue: Arc<dyn QueueProvider>,
    /// The same queues as another copy of the app sees them.
    pub other: Arc<dyn QueueProvider>,
    /// Both of the above, as an app sees them.
    pub queues: [Queue; 2],
    /// Long enough for a few calls to the service.
    pub lease: Duration,
}

impl Backend {
    pub fn new(
        queue: Arc<dyn QueueProvider>,
        other: Arc<dyn QueueProvider>,
        lease: Duration,
    ) -> Self {
        Self {
            queues: [Queue::from(queue.clone()), Queue::from(other.clone())],
            queue,
            other,
            lease,
        }
    }

    async fn send(&self, text: &str) {
        self.queue.send(JOB, &id(), text).await.expect("send");
    }

    /// The next job, which has to be there.
    async fn take(&self) -> LeasedJob {
        take(&*self.queue, JOB, self.lease).await
    }

    async fn take_elsewhere(&self) -> LeasedJob {
        take(&*self.other, JOB, self.lease).await
    }

    async fn assert_empty(&self, why: &str) {
        let received = self.other.receive(JOB, 10, Duration::ZERO, self.lease);
        let received = received.await.expect("receive");
        assert!(received.is_empty(), "{why}: {received:?}");
    }
}

/// Make one test per rule. `$backend` is an async function returning `Option<Backend>`, with
/// `None` meaning the service is not there.
macro_rules! contract_tests {
    ($backend:path) => {
        $crate::common::contract::contract_tests!($backend;
            finished_jobs_do_not_come_back
            receive_waits_then_returns_nothing
            receive_returns_when_a_job_arrives
            receive_respects_max
            jobs_come_back_when_their_lease_ends
            receipts_are_refused_once_the_lease_has_ended
            old_receipts_are_refused_and_harmless
            receipts_of_settled_jobs_are_refused
            extend_renews_for_the_requested_time
            extend_counts_from_now
            pausing_jobs_do_not_hold_up_others
            each_job_has_its_own_queue
            failed_jobs_are_kept_apart_and_counted
            failed_jobs_can_be_sent_back
            workers_share_the_jobs
            existing_queues_pass_the_check
            a_worker_retries_gives_up_and_keeps_long_jobs
        );
    };
    ($backend:path; $($case:ident)*) => {
        mod contract {
            $(
                #[tokio::test]
                async fn $case() {
                    if let Some(backend) = $backend().await {
                        $crate::common::contract::$case(backend).await;
                    }
                }
            )*
        }
    };
}
pub(crate) use contract_tests;

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn take(queue: &dyn QueueProvider, job: &str, lease: Duration) -> LeasedJob {
    let received = queue.receive(job, 1, Duration::from_secs(5), lease).await;
    let mut received = received.expect("receive");
    assert_eq!(received.len(), 1, "expected one job in {job}");
    received.remove(0)
}

/// Assert that finish, fail and extend all refuse the receipt.
async fn assert_refused(queue: &dyn QueueProvider, leased: &LeasedJob) {
    let results = [
        (
            "extend",
            queue
                .extend(JOB, leased, Duration::from_secs(30))
                .await
                .map(drop),
        ),
        ("fail", queue.fail(JOB, leased).await),
        ("finish", queue.finish(JOB, leased).await),
    ];
    for (operation, result) in results {
        assert!(
            matches!(result, Err(QueueError::LeaseLost(_))),
            "{operation} gave {result:?}"
        );
    }
}

/// Sleep until a lease that began by now has ended.
async fn outlast(lease: Duration) {
    sleep(lease + Duration::from_millis(150)).await;
}

pub async fn finished_jobs_do_not_come_back(b: Backend) {
    let text = "{\"text\": \"zażółć \\\"quoted\\\"\"}\n";
    b.send(text).await;
    let leased = b.take().await;
    assert_eq!((leased.text.as_str(), leased.tries), (text, 1));
    b.queue.finish(JOB, &leased).await.unwrap();

    outlast(b.lease).await;
    b.assert_empty("a finished job came back").await;
    assert_eq!(b.queue.failed(JOB).await.unwrap(), 0);
}

pub async fn receive_waits_then_returns_nothing(b: Backend) {
    let wait = Duration::from_millis(300);
    let started = Instant::now();
    let received = b.queue.receive(JOB, 10, wait, b.lease).await.unwrap();
    assert!(received.is_empty());
    assert!(started.elapsed() >= wait, "took {:?}", started.elapsed());
}

pub async fn receive_returns_when_a_job_arrives(b: Backend) {
    let started = Instant::now();
    let (queue, lease) = (Arc::clone(&b.other), b.lease);
    let waiting =
        tokio::spawn(async move { queue.receive(JOB, 1, Duration::from_secs(20), lease).await });
    sleep(Duration::from_millis(200)).await;
    b.send("late").await;
    let received = waiting.await.unwrap().unwrap();
    assert_eq!(received[0].text, "late");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

pub async fn receive_respects_max(b: Backend) {
    for n in 0..5 {
        b.send(&n.to_string()).await;
    }
    let lease = Duration::from_secs(60);
    let none = b.queue.receive(JOB, 0, Duration::ZERO, lease).await;
    assert!(none.unwrap().is_empty());

    let mut texts = HashSet::new();
    while texts.len() < 5 {
        let received = b.queue.receive(JOB, 2, Duration::from_secs(1), lease).await;
        let received = received.unwrap();
        assert!((1..=2).contains(&received.len()), "got {}", received.len());
        for leased in received {
            assert!(texts.insert(leased.text), "a leased job was handed out");
        }
    }
}

/// What happens to the job of a program that died.
pub async fn jobs_come_back_when_their_lease_ends(b: Backend) {
    b.send("work").await;
    let first = b.take().await;
    b.assert_empty("another worker saw a leased job").await;

    outlast(b.lease).await;
    let second = b.take_elsewhere().await;
    assert_eq!((second.text.as_str(), second.tries), ("work", 2));
    assert_ne!(second.receipt, first.receipt);
    b.other.finish(JOB, &second).await.unwrap();
}

/// The lease has ended, but nobody has taken the job yet.
pub async fn receipts_are_refused_once_the_lease_has_ended(b: Backend) {
    b.send("work").await;
    let leased = b.take().await;
    outlast(b.lease).await;
    assert_refused(&*b.queue, &leased).await;
    assert_eq!(b.take().await.tries, 2);
    assert_eq!(b.queue.failed(JOB).await.unwrap(), 0);
}

/// Another worker has the job by now, and must not lose it to the late calls.
pub async fn old_receipts_are_refused_and_harmless(b: Backend) {
    b.send("work").await;
    let old = b.take().await;
    outlast(b.lease).await;
    let current = b.take_elsewhere().await;

    assert_refused(&*b.queue, &old).await;
    b.assert_empty("a late call released the job").await;
    let finished = b.other.finish(JOB, &current).await;
    finished.expect("the current lease still stands");
}

pub async fn receipts_of_settled_jobs_are_refused(b: Backend) {
    b.send("work").await;
    let finished = b.take().await;
    b.queue.finish(JOB, &finished).await.unwrap();
    assert_refused(&*b.queue, &finished).await;

    b.send("work").await;
    let failed = b.take().await;
    b.queue.fail(JOB, &failed).await.unwrap();
    assert_refused(&*b.queue, &failed).await;

    // Also after the failed job is back in the queue.
    b.queue.retry_failed(JOB).await.unwrap();
    assert_refused(&*b.queue, &failed).await;
    assert_eq!(b.take().await.tries, 1);
}

pub async fn extend_renews_for_the_requested_time(b: Backend) {
    b.send("long").await;
    let leased = b.take().await;
    let lasts = b.queue.extend(JOB, &leased, b.lease * 3).await.unwrap();
    assert_eq!(lasts, b.lease * 3);
    sleep(b.lease * 2).await;
    b.assert_empty("the renewed lease ended early").await;

    // The same receipt stays good, and the lease still ends.
    b.queue
        .extend(JOB, &leased, b.lease * 2)
        .await
        .expect("a second renewal");
    outlast(b.lease * 2).await;
    let second = b.take_elsewhere().await;
    assert_eq!(second.tries, 2, "a renewal must not count as a try");
    assert_refused(&*b.queue, &leased).await;
}

/// A shorter lease replaces a longer one instead of adding to it.
pub async fn extend_counts_from_now(b: Backend) {
    b.send("work").await;
    let leased = b.take().await;
    b.queue.extend(JOB, &leased, b.lease * 20).await.unwrap();
    b.queue.extend(JOB, &leased, b.lease).await.unwrap();
    outlast(b.lease).await;
    assert_refused(&*b.queue, &leased).await;
    assert_eq!(b.take_elsewhere().await.tries, 2);
}

/// Jobs that wait for their next try, more than one `receive` hands out.
pub async fn pausing_jobs_do_not_hold_up_others(b: Backend) {
    for n in 0..12 {
        b.send(&n.to_string()).await;
    }
    for _ in 0..12 {
        let leased = take(&*b.queue, JOB, Duration::from_secs(60)).await;
        let pause = Duration::from_secs(600);
        b.queue.extend(JOB, &leased, pause).await.unwrap();
    }
    b.send("next").await;
    // The other copy sees the pauses too, so they are not kept in the program.
    let next = b.take_elsewhere().await;
    assert_eq!((next.text.as_str(), next.tries), ("next", 1));
    b.assert_empty("a pause ended early").await;
}

pub async fn each_job_has_its_own_queue(b: Backend) {
    b.send("work").await;
    let received = b.queue.receive(OTHER_JOB, 1, Duration::ZERO, b.lease).await;
    assert!(received.unwrap().is_empty());

    let failed = b.take().await;
    b.queue.fail(JOB, &failed).await.unwrap();
    assert_eq!(b.queue.failed(OTHER_JOB).await.unwrap(), 0);
    assert_eq!(b.queue.retry_failed(OTHER_JOB).await.unwrap(), 0);
    assert_eq!(b.queue.failed(JOB).await.unwrap(), 1);
}

pub async fn failed_jobs_are_kept_apart_and_counted(b: Backend) {
    for n in 0..3 {
        b.send(&n.to_string()).await;
        let leased = b.take().await;
        b.queue.fail(JOB, &leased).await.unwrap();
    }
    assert_eq!(b.other.failed(JOB).await.unwrap(), 3);
    outlast(b.lease).await;
    b.assert_empty("a failed job was handed out").await;
}

/// More of them than one call to a service moves.
pub async fn failed_jobs_can_be_sent_back(b: Backend) {
    assert_eq!(b.queue.retry_failed(JOB).await.unwrap(), 0);
    let lease = Duration::from_secs(60);
    let texts: HashSet<String> = (0..13).map(|n| stored(&n.to_string())).collect();
    for text in &texts {
        b.send(text).await;
        let leased = take(&*b.queue, JOB, lease).await;
        b.queue.fail(JOB, &leased).await.unwrap();
    }
    assert_eq!(b.other.retry_failed(JOB).await.unwrap(), 13);
    assert_eq!(b.queue.failed(JOB).await.unwrap(), 0);

    let mut back = HashSet::new();
    for _ in 0..13 {
        let leased = take(&*b.queue, JOB, lease).await;
        assert_eq!(leased.tries, 1, "a job sent back has all its tries again");
        b.queue.finish(JOB, &leased).await.unwrap();
        back.insert(leased.text);
    }
    assert_eq!(back, texts);
}

/// A job as dayzero stores it.
fn stored(id: &str) -> String {
    format!(r#"{{"version":1,"id":"{id}","content":null}}"#)
}

pub async fn workers_share_the_jobs(b: Backend) {
    const JOBS: usize = 24;
    for n in 0..JOBS {
        b.send(&n.to_string()).await;
    }
    let lease = Duration::from_secs(60);
    let workers = [&b.queue, &b.other, &b.queue, &b.other].map(|queue| {
        let queue = Arc::clone(queue);
        tokio::spawn(async move {
            let mut done = Vec::new();
            loop {
                let jobs = queue.receive(JOB, 3, Duration::from_millis(100), lease);
                let jobs = jobs.await.unwrap();
                if jobs.is_empty() {
                    return done;
                }
                for leased in jobs {
                    queue.finish(JOB, &leased).await.unwrap();
                    done.push(leased.text);
                }
            }
        })
    });
    let mut done = Vec::new();
    for worker in workers {
        done.extend(worker.await.unwrap());
    }
    assert_eq!(done.len(), JOBS, "a job ran twice or not at all");
    assert_eq!(done.into_iter().collect::<HashSet<_>>().len(), JOBS);
}

pub async fn existing_queues_pass_the_check(b: Backend) {
    b.queue.check(&[JOB, OTHER_JOB]).await.unwrap();
    b.queue.ping().await.unwrap();
}

/// The whole way: two workers, a job that always fails, one that fails once, and one that runs
/// longer than its lease.
pub async fn a_worker_retries_gives_up_and_keeps_long_jobs(b: Backend) {
    const WORK: JobName<String> = JobName::new(JOB);
    let [queue, other] = b.queues;
    for content in ["slow", "failing", "flaky"] {
        queue.send(WORK, content.into()).await.unwrap();
    }
    let lease = b.lease.max(Duration::from_secs(1));
    let config = JobsConfig {
        tries: 2,
        first_pause_secs: 1,
        lease_secs: lease.as_secs(),
        ..JobsConfig::default()
    };
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let runs = [&queue, &other].map(|queue| {
        let worker = Worker::new(queue.clone(), JOB, &config).unwrap();
        let (seen, stop) = (Arc::clone(&seen), shutdown.clone());
        tokio::spawn(async move {
            let work = move |message: JobMessage| {
                let (seen, tries) = (Arc::clone(&seen), message.tries);
                let content: String = message.content().unwrap();
                seen.lock().unwrap().push((content.clone(), tries));
                async move {
                    match (content.as_str(), tries) {
                        ("slow", _) => sleep(lease * 3).await,
                        ("failing", _) | ("flaky", 1) => return Err("no"),
                        _ => {}
                    }
                    Ok(())
                }
            };
            worker.run(&stop, work).await;
        })
    });

    sleep(lease * 4).await;
    let gave_up = async {
        while queue.failed(JOB).await.unwrap() == 0 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(20), gave_up).await.unwrap();
    shutdown.trigger();
    for run in runs {
        timeout(Duration::from_secs(30), run)
            .await
            .unwrap()
            .unwrap();
    }

    let mut seen = seen.lock().unwrap().clone();
    seen.sort();
    let expected = [
        ("failing", 1),
        ("failing", 2),
        ("flaky", 1),
        ("flaky", 2),
        ("slow", 1),
    ];
    assert_eq!(seen, expected.map(|(job, tries)| (job.to_string(), tries)));
    assert_eq!(queue.failed(JOB).await.unwrap(), 1);
}
