//! The database: its tables, the queries on them, and the migrations that made them.

pub mod entities;
pub mod service;

use dayzero::toasty::{self, migration::MigrationSet};

pub fn migrations() -> MigrationSet {
    toasty::embed_migrations!("tests/support/starter_toasty/db")
}
