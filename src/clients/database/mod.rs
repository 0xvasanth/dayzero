//! The app's database, through the ORM it picks.
//!
//! dayzero does not wrap the ORM. A handler gets [`sea_orm::DbConn`](crate::sea_orm::DbConn) or
//! [`toasty::Db`](crate::toasty::Db) and writes its queries as the guide of that ORM shows.
//! dayzero opens the connection, runs the [migrations](Migrations), and closes what is easy to
//! get wrong: use [`transaction`] instead of the ORM's own.
//!
//! # Errors
//!
//! A failed query becomes a [`crate::Error`] through `?`. The caller learns the kind of problem,
//! and never a table, a column or a value:
//!
//! | What happened | Status | Code |
//! | --- | --- | --- |
//! | The row is not there | 404 | `NOT_FOUND` |
//! | There is one like it already | 409 | `ALREADY_EXISTS` |
//! | Somebody else changed it first | 409 | `RESOURCE_CONFLICT` |
//! | A value that Postgres cannot use: a text with NUL, a number or date out of range, or a broken search pattern | 422 | `VALIDATION_ERROR` |
//! | A rule of the table refuses it, such as a check, a needed value, a reference or the length of a text | 422 | `BUSINESS_RULE_VIOLATION` |
//! | The database is away or overloaded, two transactions got in each other's way, or a query of Toasty took longer than [`query_timeout_secs`](crate::config::DatabaseConfig::query_timeout_secs) | 503 | `SERVICE_UNAVAILABLE` |
//! | Anything else, such as a missing table. The log has the text | 500 | `INTERNAL_SERVER_ERROR` |
//!
//! SeaORM's `one` returns an `Option`, so a missing row is `ok_or(Error::not_found("note"))?`.
#![cfg_attr(
    not(all(feature = "postgres", any(feature = "seaorm", feature = "toasty"))),
    allow(dead_code, reason = "only a feature for a database uses all of it")
)]

#[cfg(any(feature = "seaorm", feature = "toasty"))]
mod address;
mod error;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
mod meaning;
mod migrations;
mod plan;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
mod ready;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
mod scratch;
#[cfg(feature = "seaorm")]
pub mod seaorm;
#[cfg(feature = "toasty")]
pub mod toasty;
mod transaction;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
mod turn;

pub use error::DatabaseError;
pub use migrations::{Migrations, Orm, Plan};
pub use plan::Models;
pub(crate) use plan::plan;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
pub(crate) use scratch::ScratchDatabase;
pub use transaction::{Transactional, transaction};
