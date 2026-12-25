//! Stores for analytics. They are the only clients that take SQL.

#[cfg(feature = "clickhouse")]
pub mod clickhouse;
