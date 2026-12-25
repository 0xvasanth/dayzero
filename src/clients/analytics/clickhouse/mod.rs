//! ClickHouse queries and inserts, on top of the official `clickhouse` crate.
//!
//! Queries are written with that crate's own query type. This client adds failover
//! between servers, time limits, safe retries, batched inserts and errors that do not
//! leak values. Add `clickhouse = { version = "0.15", default-features = false }` to your
//! `Cargo.toml` for its `Row` derive.
//!
//! ```no_run
//! use clickhouse::Row;
//! use dayzero::clickhouse::{ClickHouse, ClickHouseError};
//! use dayzero::config::ClickHouseConfig;
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Row, Serialize, Deserialize)]
//! struct Visit { user_id: u64, path: String }
//!
//! # async fn example() -> Result<(), ClickHouseError> {
//! let clickhouse = ClickHouse::connect(&ClickHouseConfig {
//!     urls: vec!["https://ch-1:8443".into(), "https://ch-2:8443".into()],
//!     password: std::env::var("CLICKHOUSE_PASSWORD").unwrap_or_default(),
//!     ..Default::default()
//! })
//! .await?;
//!
//! clickhouse.insert("visits", &[Visit { user_id: 7, path: "/".into() }]).await?;
//!
//! // The closure may run again on another server. Pass values with `bind`, never by
//! // building them into the text.
//! let visits: Vec<Visit> = clickhouse
//!     .fetch_all(|client| {
//!         client.query("SELECT ?fields FROM visits WHERE user_id = ?").bind(7)
//!     })
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! For many small writes, use an [`Inserter`].
//!
//! # Failover
//!
//! One server is used until it fails, then the next in the list. Reads that fail to
//! connect, or that the server refuses with a code that another try can fix, are repeated
//! on the next server within the time limit. Inserts and [`execute`] are not, since they may
//! have taken effect. If one fails to connect or runs out of time, only what comes after it goes
//! to the next server.
//!
//! A server that accepts a query and then goes silent is noticed too. While a request waits,
//! the client checks every `connect_timeout_secs` whether the server still answers, so a
//! slow query is not mistaken for a dead server. It knows after twice `connect_timeout_secs`.
//! Then a read is repeated on the next server. An insert or [`execute`] goes on waiting, and only
//! what comes after it goes there. If `query_timeout_secs` is too short for this check, a read that
//! runs out of time also moves later requests to the next server.
//!
//! # Avoiding duplicates
//!
//! After an insert fails with a lost connection or a timeout, its rows may or may not be
//! stored. [`insert_with_token`] makes it safe to send **the same rows with the same
//! token** again, under all of these conditions:
//!
//! - The table is a `Replicated*MergeTree` or `SharedMergeTree`, or it is a plain
//!   `*MergeTree` with the table setting `non_replicated_deduplication_window` above 0.
//!   That setting is 0 by default, and then **tokens do nothing**. Other engines ignore
//!   tokens as well.
//! - The earlier attempt is still remembered: by default the last 1000 inserted blocks
//!   for up to 7 days on replicated tables (`replicated_deduplication_window` and
//!   `replicated_deduplication_window_seconds`), or the number of blocks you set.
//! - The server setting `insert_deduplicate` is on, as it is by default.
//! - With several `urls`, the table is a replicated or shared one. The next attempt may go to
//!   another server, and a plain `*MergeTree` knows only the tokens that it got itself.
//! - The insert has at most 1 048 449 rows (`max_insert_block_size`). A larger one is
//!   split into blocks, and part of it can be stored when it fails.
//!
//! Only the token is compared, not the rows: different rows with a used token are dropped
//! without an error. Materialized views are not covered unless
//! `deduplicate_blocks_in_dependent_materialized_views` is on.
//!
//! # Row types
//!
//! Field names must match column names, and field types must match column types exactly. A
//! mismatch is an error that names the column, and no value ever ends up in another column.
//!
//! An inserted row may leave out columns, but only those with a `DEFAULT` in the table, also
//! if they are `Nullable`.
//!
//! The `clickhouse` crate does not know every type, such as `AggregateFunction` and a `Tuple`
//! whose parts have names. It refuses an insert into a table that has one in any column, and a
//! query that returns one. Turn its check off for such a table, and only there, because the
//! server then stores rows of a wrong type as garbage:
//! `clickhouse.client().clone().with_validation(false)`.
//!
//! # Tables that change while the app runs
//!
//! Change a table in steps that fit both versions of the app: add a column with a `DEFAULT`,
//! release the app that fills it, and remove a column one release after its last use.
//!
//! The crate asks for the columns of a table once and remembers them. When the server
//! refuses them because the table has changed, [`insert`](ClickHouse::insert) asks again and
//! sends the rows once more. The server refuses columns before it reads a row, so no row is
//! stored twice. Rows that really do not fit are an error until the table fits them again.
//!
//! # Lists
//!
//! Pass a list with `bind`, as in `WHERE id IN ?`. The crate's `param` does not escape text
//! inside a list correctly: a backslash is an error or changes the value.
//!
//! # Errors
//!
//! ClickHouse quotes parts of the query in its messages, and with them the bound values.
//! [`ClickHouseError`] therefore holds only the error's code and name, and the query ID,
//! which finds the full message in `system.query_log`. The `clickhouse` and `hyper` crates log
//! queries and those messages at the levels `debug` and `trace`, so leave them at `info`.
//!
//! [`execute`]: ClickHouse::execute
//! [`insert_with_token`]: ClickHouse::insert_with_token

mod client;
mod error;
mod insert;
mod inserter;
mod read;
mod servers;
mod transport;

pub use client::ClickHouse;
pub use error::ClickHouseError;
pub use inserter::{FailedBatch, Inserter, InserterConfig};
pub use read::RowStream;
