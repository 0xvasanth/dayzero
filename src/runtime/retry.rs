//! Trying again, with growing pauses.

use std::fmt::Display;
use std::time::Duration;

use tokio::time::{Instant, sleep};
use uuid::Uuid;

/// Run `work` until it succeeds, fails in a way that `temporary` says will not pass, or the
/// next try would start after `deadline`. Returns the last result.
///
/// The pauses grow from `first` to `longest`, see [`backoff`]. Each failure that is tried again
/// is logged as a warning about `what`. A try can hang past the deadline, so `work` brings a time
/// limit of its own. Use it only for work that does no harm when it is done twice.
#[cfg_attr(
    not(any(
        feature = "redis",
        feature = "clickhouse",
        feature = "seaorm",
        feature = "toasty"
    )),
    allow(dead_code)
)]
pub(crate) async fn retry<T, E, F, Fut>(
    what: &str,
    (first, longest): (Duration, Duration),
    deadline: Instant,
    temporary: impl Fn(&E) -> bool,
    mut work: F,
) -> Result<T, E>
where
    E: Display,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let mut failures = 0;
    loop {
        let error = match work().await {
            Err(error) if temporary(&error) => error,
            result => return result,
        };
        let pause = backoff(failures, first, longest);
        if deadline.saturating_duration_since(Instant::now()) <= pause {
            return Err(error);
        }
        tracing::warn!(what, %error, ?pause, "failed, retrying");
        sleep(pause).await;
        failures = failures.saturating_add(1);
    }
}

/// The wait before retry number `retry`, counted from 0.
///
/// It doubles from `first` up to `max`, and is never longer than that. Each wait is then cut by a
/// random amount of up to half, so that callers which failed together do not come back together.
pub(crate) fn backoff(retry: u32, first: Duration, max: Duration) -> Duration {
    let full = first.saturating_mul(2_u32.saturating_pow(retry)).min(max);
    // The last 32 bits of a version 4 UUID are all random.
    let random = Uuid::new_v4().as_u128() as u32;
    full / 2 + (full / 2).mul_f64(f64::from(random) / f64::from(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: Duration = Duration::from_millis(100);
    const MAX: Duration = Duration::from_secs(2);

    #[test]
    fn doubles_up_to_the_limit_and_keeps_at_least_half() {
        for (retry, full) in [(0, 100), (1, 200), (4, 1600), (5, 2000), (u32::MAX, 2000)] {
            let full = Duration::from_millis(full);
            for _ in 0..200 {
                let wait = backoff(retry, FIRST, MAX);
                assert!(wait >= full / 2 && wait <= full, "retry {retry}: {wait:?}");
            }
        }
    }

    /// Both can come from settings that somebody changed one at a time.
    #[test]
    fn a_first_wait_above_the_limit_is_cut_to_it() {
        for retry in [0, 3] {
            let wait = backoff(retry, MAX, FIRST);
            assert!(wait >= FIRST / 2 && wait <= FIRST, "{wait:?}");
        }
        assert_eq!(backoff(0, FIRST, Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn waits_differ_between_callers() {
        let waits: std::collections::HashSet<_> = (0..20).map(|_| backoff(3, FIRST, MAX)).collect();
        assert!(waits.len() > 10);
    }

    #[test]
    fn huge_settings_do_not_overflow() {
        assert!(backoff(9, Duration::MAX, Duration::MAX) >= Duration::MAX / 2);
        assert_eq!(backoff(3, Duration::ZERO, Duration::ZERO), Duration::ZERO);
    }

    /// How long it took, how often it tried, and what came out.
    async fn run(limit: Duration, works_after: u32, passing: bool) -> (Duration, u32, bool) {
        let start = Instant::now();
        let mut tries = 0;
        let work = || {
            tries += 1;
            let result = if tries > works_after {
                Ok(())
            } else {
                Err("refused")
            };
            async move { result }
        };
        let result = retry("test", (FIRST, MAX), start + limit, |_| passing, work).await;
        (start.elapsed(), tries, result.is_ok())
    }

    #[tokio::test(start_paused = true)]
    async fn tries_again_until_it_works() {
        let (took, tries, worked) = run(Duration::from_secs(60), 3, true).await;
        assert_eq!((tries, worked), (4, true));
        // Pauses of 100, 200 and 400 ms, each cut by up to half.
        assert!(took >= Duration::from_millis(350), "{took:?}");
        assert!(took <= Duration::from_millis(710), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn stops_at_the_deadline_and_at_an_error_that_will_not_pass() {
        let limit = Duration::from_secs(10);
        let (took, tries, worked) = run(limit, u32::MAX, true).await;
        // Tokio rounds a pause up to a whole millisecond, so the last one can reach the limit.
        assert!(took <= limit && took > limit - MAX, "{took:?}");
        assert!(tries > 5 && !worked);
        assert_eq!(
            run(limit, u32::MAX, false).await,
            (Duration::ZERO, 1, false)
        );
    }
}
