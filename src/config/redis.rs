//! The `redis` section.

use std::fmt;

use serde::Deserialize;

use crate::config::checks::not_blank;
use crate::config::redact::redact_url;

/// Where a Redis is, and whether the app needs it.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RedisConfig {
    /// Connection URL. Must not be blank.
    #[serde(deserialize_with = "not_blank")]
    pub url: String,
    /// Whether the app refuses to start when Redis does not answer. Otherwise it only logs a
    /// warning. This counts for the section `redis` and what uses it directly, such as a rate
    /// limit. A queue and a cache have a `required` of their own, so it does nothing in
    /// `queue.redis` and `cache.redis`.
    pub required: bool,
}

impl Default for RedisConfig {
    fn default() -> Self {
        Self {
            url: "redis://localhost:6379".into(),
            required: true,
        }
    }
}

impl fmt::Debug for RedisConfig {
    /// Hides the password in `url`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { url, required } = self;
        f.debug_struct("RedisConfig")
            .field("url", &redact_url(url))
            .field("required", required)
            .finish()
    }
}
