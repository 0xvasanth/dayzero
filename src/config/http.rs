//! The `http` section.

use serde::Deserialize;

use crate::config::checks::at_least_one;

/// Settings for calls to other services over HTTP.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    /// Seconds to wait for a connection. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub connect_timeout_secs: u64,
    /// Seconds a call may take, with every retry and reading the response. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub timeout_secs: u64,
    /// How many times to try again after the first attempt fails. 0 turns retries off.
    pub retries: u32,
    /// Value of the `User-Agent` header.
    pub user_agent: String,
    /// The largest response to read into memory, in bytes. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub max_response_bytes: u64,
    /// Failures in a row after which calls to a host are refused for a while. 0, the
    /// default, turns this off.
    pub circuit_breaker_failures: u32,
    /// Seconds a host is left alone before one call is let through to test it.
    /// At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub circuit_breaker_cooldown_secs: u64,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            connect_timeout_secs: 5,
            timeout_secs: 30,
            retries: 2,
            user_agent: "dayzero".into(),
            max_response_bytes: 10 * 1024 * 1024,
            circuit_breaker_failures: 0,
            circuit_breaker_cooldown_secs: 30,
        }
    }
}
