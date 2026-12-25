//! The connection to Redis that the cache, the queue and the limits share.

mod client;
mod connection;
mod error;
mod script;
#[cfg(test)]
pub(crate) mod slot;
mod subscribe;

pub use client::Redis;
pub use connection::RedisConnection;
pub use error::RedisError;
pub(crate) use error::{describe, is_unavailable};
