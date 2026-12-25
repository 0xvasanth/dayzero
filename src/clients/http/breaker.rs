//! Stops calls to a host that keeps failing.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::time::Instant;

/// Hosts to remember before forgetting those that are not being refused.
const MAX_HOSTS: usize = 1024;

#[derive(Default)]
struct Host {
    failures: u32,
    /// Calls are refused until then.
    refused_until: Option<Instant>,
}

/// Counts failures in a row for each host. Only failing hosts are remembered.
pub(super) struct Breaker {
    threshold: u32,
    cooldown: Duration,
    hosts: Mutex<HashMap<String, Host>>,
}

impl Breaker {
    /// A `threshold` of 0 turns the breaker off.
    pub(super) fn new(threshold: u32, cooldown: Duration) -> Self {
        Self {
            threshold,
            cooldown,
            hosts: Mutex::default(),
        }
    }

    fn hosts(&self) -> MutexGuard<'_, HashMap<String, Host>> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a call may go ahead. After the cooldown one call may, and the others wait
    /// another cooldown for its outcome.
    pub(super) fn admit(&self, host: &str) -> bool {
        if self.threshold == 0 {
            return true;
        }
        let now = Instant::now();
        let mut hosts = self.hosts();
        let Some(state) = hosts.get_mut(host) else {
            return true;
        };
        match state.refused_until {
            Some(until) if now < until => false,
            Some(_) => {
                state.refused_until = Some(now + self.cooldown);
                true
            }
            None => true,
        }
    }

    /// Record how a call went. Returns whether calls to the host are now refused.
    pub(super) fn record(&self, host: &str, failed: bool) -> bool {
        if self.threshold == 0 {
            return false;
        }
        let now = Instant::now();
        let mut hosts = self.hosts();
        if !failed {
            hosts.remove(host);
            return false;
        }
        if hosts.len() >= MAX_HOSTS && !hosts.contains_key(host) {
            hosts.retain(|_, state| state.refused_until.is_some_and(|until| now < until));
        }
        let state = hosts.entry(host.to_owned()).or_default();
        state.failures = state.failures.saturating_add(1);
        if state.failures < self.threshold {
            return false;
        }
        if state.failures == self.threshold {
            tracing::warn!(host, "host keeps failing, refusing calls to it for now");
        }
        state.refused_until = Some(now + self.cooldown);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COOLDOWN: Duration = Duration::from_secs(10);

    #[tokio::test(start_paused = true)]
    async fn opens_after_failures_in_a_row_and_tests_with_one_call() {
        let breaker = Breaker::new(2, COOLDOWN);
        assert!(!breaker.record("a", true));
        assert!(
            !breaker.record("a", false),
            "a success starts the count over"
        );
        assert!(!breaker.record("a", true));
        assert!(breaker.record("a", true));
        assert!(!breaker.admit("a"));
        assert!(breaker.admit("b"), "other hosts are not affected");

        tokio::time::advance(COOLDOWN).await;
        assert!(breaker.admit("a"));
        assert!(!breaker.admit("a"), "only one call tests the host");
        assert!(breaker.record("a", true), "one failed test is enough");
        assert!(!breaker.admit("a"));

        tokio::time::advance(COOLDOWN).await;
        assert!(breaker.admit("a"));
        breaker.record("a", false);
        assert!(breaker.admit("a") && breaker.admit("a"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_test_call_that_never_reports_back_does_not_block_the_host_forever() {
        let breaker = Breaker::new(1, COOLDOWN);
        breaker.record("a", true);
        tokio::time::advance(COOLDOWN).await;
        assert!(breaker.admit("a"));
        tokio::time::advance(COOLDOWN).await;
        assert!(breaker.admit("a"));
    }

    #[test]
    fn remembers_a_limited_number_of_hosts() {
        let breaker = Breaker::new(5, COOLDOWN);
        for host in 0..5000 {
            breaker.record(&host.to_string(), true);
        }
        assert!(breaker.hosts().len() <= MAX_HOSTS);
    }
}
