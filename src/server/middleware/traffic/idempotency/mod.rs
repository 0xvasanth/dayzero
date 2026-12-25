//! Requests that are safe to repeat.

mod answer;
mod config;
mod layer;
mod memory;
#[cfg(feature = "redis")]
mod redis;
#[cfg(test)]
mod tests;
mod work;

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use crate::server::middleware::traffic::StoreError;

pub use config::IdempotencyConfig;
pub use layer::idempotency;

/// The longest time a key or an answer is kept: ten years. Neither the clock of a program nor that
/// of Redis can hold every number that is added to it.
const LONGEST_KEEP: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// Remembers requests and their answers.
///
/// `key` and `fingerprint` are hashes. `token` is unique to each request, so that one which lost
/// its key to another cannot change it.
#[async_trait]
trait Store: Send + Sync {
    /// Take the key if it is free, for at most `hold`, or say what it is used for. Of two calls
    /// at once, only one may start.
    async fn begin(
        &self,
        key: &str,
        fingerprint: &str,
        token: &str,
        hold: Duration,
    ) -> Result<State, StoreError>;

    /// Keep the answer, if the key still belongs to `token`.
    async fn finish(
        &self,
        key: &str,
        token: &str,
        answer: Kept,
        keep: Duration,
    ) -> Result<(), StoreError>;

    /// Free the key, if it still belongs to `token` and has no answer.
    async fn release(&self, key: &str, token: &str) -> Result<(), StoreError>;
}

/// What a store knows about a key.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// It was free, and now belongs to the caller.
    Started,
    /// Another request with the same key and content is being handled.
    InProgress,
    /// The key was used for a request with other content.
    Mismatch,
    /// The request was handled before, with this answer.
    Done(Kept),
}

/// An answer that is kept for repeats.
#[derive(Clone, PartialEq, Eq)]
struct Kept {
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    body: Bytes,
}

impl fmt::Debug for Kept {
    /// Leaves out the headers and the body, which may hold personal data.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kept")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}
