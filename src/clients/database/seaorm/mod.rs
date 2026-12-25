//! Connects [SeaORM](https://docs.rs/sea-orm) to the rest of dayzero.
//!
//! SeaORM itself is `dayzero::sea_orm`, and what migrations need is `dayzero::sea_orm_migration`.
//! Its macros write `sea_orm::…`, so a file with models or migrations brings that name in:
//!
//! ```
//! pub mod note {
//!     use dayzero::sea_orm::{self, entity::prelude::*};
//!
//!     #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
//!     #[sea_orm(table_name = "notes")]
//!     pub struct Model {
//!         #[sea_orm(primary_key)]
//!         pub id: i64,
//!         pub title: String,
//!     }
//!
//!     #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
//!     pub enum Relation {}
//!     impl ActiveModelBehavior for ActiveModel {}
//! }
//! ```
//!
//! SeaORM also has functions that take SQL text, and transactions of its own, whose commit hides
//! an ignored error. Copy [this `clippy.toml`][list] beside the `Cargo.toml` of an app, and
//! `cargo clippy -- -D warnings` refuses them.
//!
//! [list]: https://github.com/0xvasanth/dayzero/blob/main/examples/starter/clippy.toml

mod connect;
mod error;
mod health;
mod migrate;
#[cfg(feature = "postgres")]
mod postgres;
mod transaction;

pub use connect::connect;
pub(crate) use connect::{close_on, close_own_on, plan};
pub use health::health;
pub(super) use migrate::run_statement;
pub(crate) use sea_orm::DbConn;
