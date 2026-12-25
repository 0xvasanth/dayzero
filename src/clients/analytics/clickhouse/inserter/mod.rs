//! Collecting rows in memory and storing them in batches.

mod config;
mod queue;
mod start;
mod worker;

pub use config::InserterConfig;
pub use queue::Inserter;
pub(super) use start::Closing;

use crate::clients::analytics::clickhouse::ClickHouseError;

/// Rows that an [`Inserter`] could not store.
///
/// After a lost connection or a timeout they may have been stored after all. Sending them
/// again with [`insert_with_token`](crate::clickhouse::ClickHouse::insert_with_token) and this `token`
/// is safe on tables that support it, see
/// [avoiding duplicates](crate::clickhouse#avoiding-duplicates).
#[derive(Debug)]
#[non_exhaustive]
pub struct FailedBatch<T> {
    /// The rows, in the order they were written.
    pub rows: Vec<T>,
    /// Why they were not stored.
    pub error: ClickHouseError,
    /// The deduplication token they were sent with.
    pub token: String,
}
