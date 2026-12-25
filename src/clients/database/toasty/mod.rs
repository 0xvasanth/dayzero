//! Connects [Toasty](https://docs.rs/toasty) to the rest of dayzero.
//!
//! Toasty itself is [`dayzero::toasty`](crate::toasty). Its macros write `toasty::…`, so a file
//! with models or queries brings that name in, and the app needs no `toasty` in its own
//! `Cargo.toml`:
//!
//! ```no_run
//! use dayzero::{Error, Result, database::Migrations, toasty};
//!
//! #[derive(Debug, toasty::Model)]
//! struct User {
//!     #[key]
//!     id: i64,
//!     name: String,
//! }
//!
//! # async fn start(config: dayzero::config::DatabaseConfig) -> Result<()> {
//! // In an app: `toasty::embed_migrations!()`.
//! toasty::migration::MigrationSet::default().plan().run(&config).await?;
//!
//! let models = toasty::models!(crate::*);
//! let mut db = dayzero::database::toasty::connect(&config, models).await?;
//! let user = User::get_by_id(&mut db, 1).await?;
//! # Ok(())
//! # }
//! ```
//!
//! Toasty's own tool, `toasty-cli`, compares the models with the last migration and writes the
//! next `.sql` file. What it cannot write goes into a [`Step`] between those files, see
//! [`MigrationList`].
//!
//! Toasty also has transactions of its own, whose commit hides an ignored error. Copy [this
//! `clippy.toml`][list] beside the `Cargo.toml` of an app, and `cargo clippy -- -D warnings`
//! refuses them, and SQL text as well.
//!
//! [list]: https://github.com/0xvasanth/dayzero/blob/main/examples/starter/clippy.toml

mod connect;
mod driver;
mod error;
mod health;
mod list;
mod migrate;
#[doc(hidden)]
pub mod reexport;
mod step;
mod transaction;

pub(crate) use ::toasty::Db;
pub use connect::connect;
pub(crate) use connect::plan;
pub use health::health;
pub use list::MigrationList;
#[cfg(not(feature = "seaorm"))]
pub(super) use migrate::run_statement;
pub use step::{Change, Step};
