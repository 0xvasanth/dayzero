//! Values that are kept for a while, so that they need not be worked out every time.
//!
//! ```no_run
//! # use std::time::Duration;
//! use dayzero::cache::Cache;
//!
//! # async fn count_notes() -> dayzero::Result<u64> { Ok(7) }
//! async fn show_count(cache: Cache) -> dayzero::Result<u64> {
//!     let minute = Duration::from_secs(60);
//!     cache.get_or_compute("note-count", minute, count_notes).await
//! }
//! ```
//!
//! # How a value is stored
//!
//! This is part of what 1.0 promises: every later release reads what this one wrote. The value
//! is JSON, without anything around it. In an app with the key prefix `notes`, the value
//! `note-count` has the key `{notes:cache:note-count}:value` in Redis. The braces belong to its
//! name: they keep it together with its lock in a Redis cluster.

mod client;
mod error;
mod redis;

pub use client::Cache;
pub use error::CacheError;
