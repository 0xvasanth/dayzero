//! How often the same client or caller may come.

mod layer;
mod limit;
mod memory;
#[cfg(feature = "redis")]
mod redis;

use std::time::Duration;

use async_trait::async_trait;

use crate::server::middleware::traffic::StoreError;

pub use layer::rate_limit;
pub use limit::RateLimit;

/// Counts requests.
#[async_trait]
trait Store: Send + Sync {
    /// Count one request for `key` and say whether it is within `limit`. A refused request must
    /// not count. Of two calls at once, both count.
    async fn take(&self, key: &str, limit: &RateLimit) -> Result<Status, StoreError>;
}

/// A store's answer about one request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    /// Whether the request may go ahead.
    allowed: bool,
    /// How many more may follow at once.
    remaining: u32,
    /// How long until the full limit is available again.
    reset_after: Duration,
    /// How long until the next request is allowed. Zero if this one was.
    retry_after: Duration,
}
