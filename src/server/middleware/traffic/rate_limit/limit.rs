//! The numbers of a rate limit.

use std::time::Duration;

use serde::Deserialize;

use crate::config::checks::at_least_one;
use crate::server::middleware::traffic::rate_limit::Status;

/// How many requests may come from the same client or caller. Works as a section of the app's own
/// settings.
///
/// All of them may come at once. After that they become available again one by one, spread
/// evenly over the period, so there is no moment at which twice as many get through.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RateLimit {
    /// Requests allowed per period. At least 1; code that sets 0 gets 1.
    #[serde(deserialize_with = "at_least_one")]
    pub requests: u32,
    /// Length of the period in seconds. At least 1; code that sets 0 gets 1.
    #[serde(deserialize_with = "at_least_one")]
    pub period_secs: u64,
    /// Whether to refuse requests with 503 while the store is unavailable, instead of
    /// letting them all through. Turn on where the limit protects a secret, such as a
    /// sign-in.
    pub deny_without_store: bool,
}

impl Default for RateLimit {
    /// 100 requests a minute, not refusing without a store.
    fn default() -> Self {
        Self {
            requests: 100,
            period_secs: 60,
            deny_without_store: false,
        }
    }
}

impl RateLimit {
    /// Microseconds until one more request becomes available.
    pub(super) fn interval(&self) -> u64 {
        // Kept below what Lua, which counts in floating point, represents exactly.
        const LONGEST: u64 = 10 * 365 * 24 * 60 * 60;
        let period = self.period_secs.clamp(1, LONGEST) * 1_000_000;
        period.div_ceil(self.requests.max(1).into())
    }

    /// Microseconds until all requests are available, after using them all.
    pub(super) fn window(&self) -> u64 {
        self.interval() * u64::from(self.requests.max(1))
    }

    /// `backlog` is how long until all requests are available again.
    pub(super) fn status(&self, allowed: bool, backlog: u64) -> Status {
        let (interval, window) = (self.interval(), self.window());
        let remaining = window.saturating_sub(backlog) / interval;
        let retry = if allowed {
            0
        } else {
            (backlog + interval).saturating_sub(window)
        };
        Status {
            allowed,
            remaining: u32::try_from(remaining).unwrap_or(u32::MAX),
            reset_after: Duration::from_micros(backlog),
            retry_after: Duration::from_micros(retry),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_reject_zero() {
        let read = |text: &str| serde_json::from_str::<RateLimit>(text);
        let five = RateLimit {
            requests: 5,
            ..Default::default()
        };
        assert_eq!(read(r#"{"requests":5}"#).unwrap(), five);
        assert!(read(r#"{"requests":0}"#).is_err());
        assert!(read(r#"{"period_secs":0}"#).is_err());
    }
}
