//! Failed jobs, on their way back to run again.

use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

use futures::future::join_all;

use crate::clients::queue::sqs::queue::{MAX_BATCH, SqsQueue};
use crate::clients::queue::stored::StoredJob;
use crate::clients::queue::{LeasedJob, QueueError};

/// How long to wait for a failed job before they all count as sent. Without waiting, SQS asks only
/// some of its servers.
const WAIT: Duration = Duration::from_secs(2);
const LEASE: Duration = Duration::from_secs(60);

/// Move every job from one SQS queue to the other, and return how many there were.
///
/// Of several with the same text that nobody can read, one goes back and the others stay. They come
/// from another program, because each job of dayzero has an id in its text.
pub(super) async fn send_back(sqs: &SqsQueue, from: &str, to: &str) -> Result<u64, QueueError> {
    let mut sent = HashSet::new();
    let mut last_sent = Instant::now();
    loop {
        let mut jobs = sqs.take(from, MAX_BATCH, WAIT, LEASE).await?;
        let is_empty = jobs.is_empty();
        // One that has already failed again stays, or this could go on for ever.
        jobs.retain(|job| sent.insert(fingerprint(job)));
        if jobs.is_empty() {
            // There can be others behind those that stay. After a whole lease without one, SQS only
            // hands out the same ones again.
            if is_empty || last_sent.elapsed() > LEASE {
                return Ok(sent.len() as u64);
            }
            continue;
        }
        let moves = jobs.iter().map(async |job| {
            sqs.send_text(to, &job.text).await?;
            sqs.delete(from, job).await
        });
        // All of them to the end, even after a failure: a job that is sent but not deleted would be
        // sent once more the next time.
        join_all(moves)
            .await
            .into_iter()
            .collect::<Result<(), _>>()?;
        last_sent = Instant::now();
    }
}

/// Stands for what a job keeps when it fails and is sent back: its id, or else all of its text. The
/// id of SQS is a new one each time. A hash, because a text can have 1 MiB.
fn fingerprint(job: &LeasedJob) -> u64 {
    let mut hasher = DefaultHasher::new();
    match StoredJob::read(&job.text) {
        Ok(stored) => stored.id.hash(&mut hasher),
        Err(_) => job.text.hash(&mut hasher),
    }
    hasher.finish()
}
