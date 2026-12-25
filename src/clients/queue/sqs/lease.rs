//! Which jobs this copy of the app holds, and for how long.
//!
//! SQS accepts a receipt whose lease has ended, and would act on a job that another worker has by
//! now. So late calls are refused here.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use crate::clients::queue::{LeasedJob, QueueError};
use crate::config::jobs::LONGEST_SQS_LEASE_SECS;

/// SQS counts its limit from when it handed out the job, however often the lease is renewed. A
/// minute less, because that was a little before we heard of it.
const LONGEST: Duration = Duration::from_secs(LONGEST_SQS_LEASE_SECS - 60);

/// The leases, by receipt.
#[derive(Default)]
pub(super) struct Leases(Mutex<HashMap<String, Lease>>);

struct Lease {
    began: Instant,
    ends: Instant,
    /// Whether the job already stands among the failed ones.
    copied: bool,
}

impl Leases {
    pub(super) fn begin(&self, receipt: &str, began: Instant, seconds: u64) {
        let mut leases = self.lock();
        let now = Instant::now();
        leases.retain(|_, lease| lease.ends > now);
        let ends = began + Duration::from_secs(seconds);
        let lease = Lease {
            began,
            ends,
            copied: false,
        };
        leases.insert(receipt.to_owned(), lease);
    }

    /// Fail unless `leased` is still held.
    pub(super) fn check(&self, leased: &LeasedJob) -> Result<(), QueueError> {
        self.longest(leased).map(|_| ())
    }

    /// The most seconds that the lease of `leased` can last from now on.
    pub(super) fn longest(&self, leased: &LeasedJob) -> Result<u64, QueueError> {
        let now = Instant::now();
        let leases = self.lock();
        let lease = leases
            .get(&leased.receipt)
            .filter(|lease| lease.ends > now)
            .ok_or_else(|| QueueError::lease_lost(leased))?;
        Ok(LONGEST.saturating_sub(now - lease.began).as_secs())
    }

    /// Remember that `leased` stands among the failed ones, and only has to go from here.
    pub(super) fn set_copied(&self, leased: &LeasedJob) {
        if let Some(lease) = self.lock().get_mut(&leased.receipt) {
            lease.copied = true;
        }
    }

    pub(super) fn is_copied(&self, leased: &LeasedJob) -> bool {
        let leases = self.lock();
        leases
            .get(&leased.receipt)
            .is_some_and(|lease| lease.copied)
    }

    pub(super) fn renew(&self, leased: &LeasedJob, from: Instant, seconds: u64) {
        if let Some(lease) = self.lock().get_mut(&leased.receipt) {
            lease.ends = from + Duration::from_secs(seconds);
        }
    }

    pub(super) fn end(&self, leased: &LeasedJob) {
        self.lock().remove(&leased.receipt);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Lease>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The latest moment SQS can have handed out the jobs of an answer. The lease runs from then,
/// not from when a slow answer arrived.
pub(super) fn latest_start(asked: Instant, wait: Duration, answered: Instant) -> Instant {
    answered.min(asked + wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn job(receipt: &str) -> LeasedJob {
        LeasedJob {
            id: "1".into(),
            receipt: receipt.into(),
            text: String::new(),
            tries: 1,
        }
    }

    #[test]
    fn a_slow_answer_does_not_stretch_the_lease() {
        let asked = Instant::now();
        let after = |seconds| asked + Duration::from_secs(seconds);
        let start =
            |wait, answered| latest_start(asked, Duration::from_secs(wait), after(answered));
        // Without waiting, the lease can only have begun when we asked.
        assert_eq!(start(0, 8), asked);
        // While SQS waits for a job, it may hand one out at any moment up to the end.
        assert_eq!(start(5, 3), after(3));
        assert_eq!(start(5, 8), after(5));
    }

    /// SQS refuses a time that ends after the 12 hours, and the pause would be lost.
    #[test]
    fn a_pause_ends_within_the_12_hours_that_sqs_allows() {
        let Some(began) = Instant::now().checked_sub(HOUR * 11) else {
            return; // This machine has not been up for that long.
        };
        let leases = Leases::default();
        leases.begin("a", began, 12 * 60 * 60);
        let left = leases.longest(&job("a")).unwrap();
        assert!((58 * 60..=59 * 60).contains(&left), "{left} seconds");
    }

    #[test]
    fn a_receipt_is_good_until_its_lease_ends() {
        let leases = Leases::default();
        let now = Instant::now();
        leases.begin("held", now, 60);
        leases.check(&job("held")).unwrap();
        assert!(leases.check(&job("of another copy")).is_err());

        leases.renew(&job("held"), now, 0);
        assert!(leases.check(&job("held")).is_err(), "given back");

        leases.begin("done", now, 60);
        leases.end(&job("done"));
        assert!(leases.check(&job("done")).is_err(), "finished");
    }
}
