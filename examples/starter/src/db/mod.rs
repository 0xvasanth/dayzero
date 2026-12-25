//! The database: its tables, the queries on them, and the migrations that made them.

pub mod entities;
mod migrations;
pub mod service;

pub use migrations::Migrator;
