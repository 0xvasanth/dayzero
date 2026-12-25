//! The settings for requests that are safe to repeat.

use serde::Deserialize;

use crate::config::checks::at_least_one;

/// Settings for [`idempotency`](crate::server::middleware::idempotency). Works as a section of the
/// app's own settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct IdempotencyConfig {
    /// Seconds to keep a response for replay. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub keep_secs: u64,
    /// Seconds a handler may take. At least 1. It is then dropped and the answer is 504:
    /// only a known limit makes it safe to free the key of a copy of the app that crashed. It
    /// counts instead of `server.time_limit_secs` and of any other limit around this layer.
    #[serde(deserialize_with = "at_least_one")]
    pub handler_timeout_secs: u64,
    /// Largest response body to keep, in bytes. A larger response is sent once, and a
    /// repeat of its request gets a 409.
    pub max_response_bytes: usize,
    /// Whether to refuse unsafe requests that have no key, with 400.
    pub require_key: bool,
}

impl Default for IdempotencyConfig {
    /// Keeps responses of up to 1 MiB for a day, allows handlers a minute, and lets
    /// requests without a key through.
    fn default() -> Self {
        Self {
            keep_secs: 24 * 60 * 60,
            handler_timeout_secs: 60,
            max_response_bytes: 1024 * 1024,
            require_key: false,
        }
    }
}
