//! The `cache` section.

use serde::Deserialize;

use crate::config::RedisConfig;
use crate::config::checks::{name_or_empty, yes};

/// Where cached values are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheKind {
    /// Redis, with the feature `redis`.
    Redis,
}

/// Settings for the cache.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CacheConfig {
    /// Where the values are kept: `redis`.
    pub provider: CacheKind,
    /// Every key starts with `{key_prefix:cache:`, so that apps can share one Redis. Letters,
    /// digits, `-` and `_`. Empty means the name of the app.
    #[serde(default, deserialize_with = "name_or_empty")]
    pub key_prefix: String,
    /// Whether the app refuses to start when the cache does not answer. Otherwise it only logs a
    /// warning.
    #[serde(default = "yes")]
    pub required: bool,
    /// A Redis for the cache alone, instead of the one in the shared `redis` section.
    #[serde(default)]
    pub redis: Option<RedisConfig>,
}

impl CacheConfig {
    /// The settings of a cache in `provider`, with the default for everything else.
    pub fn new(provider: CacheKind) -> Self {
        Self {
            provider,
            key_prefix: String::new(),
            required: true,
            redis: None,
        }
    }
}
