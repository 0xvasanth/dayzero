//! How much, how long and how often.

mod idempotency;
mod per;
mod rate_limit;
#[cfg(feature = "redis")]
mod redis;
mod time_limit;

pub use idempotency::{IdempotencyConfig, idempotency};
pub use per::Per;
pub use rate_limit::{RateLimit, rate_limit};
pub use time_limit::time_limit;

/// What the layers ask for.
#[cfg(feature = "redis")]
type Redis = crate::clients::providers::redis::Redis;
/// Never among the clients.
#[cfg(not(feature = "redis"))]
struct Redis;

/// Why a store could not answer. The text goes to the logs and never to a client. It names no
/// key, which may be secret.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
struct StoreError(String);
