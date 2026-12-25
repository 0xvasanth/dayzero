//! Reads the settings from files, then from environment variables, and reports every
//! mistake at once.
//!
//! - `options`: [`Loader`], what to read
//! - `load`: the steps, in order
//! - `own`: the sections that an app adds
//! - `files`, `yaml`, `shape`, `file_check`: the settings files, and what is refused there
//! - `variables`, `assign`, `alias`: environment variables, and the settings they mean
//! - `probe`, `schema`, `names`, `nearest`: which settings a type has, and their names
//! - `tree`, `merge`: the values of all sources, put over each other
//! - `read`, `setting`, `value`, `section`, `fault`: turning them into a type
//! - `report`, `error`, `hint`: the mistakes, and how to correct them

mod alias;
mod assign;
mod error;
mod fault;
mod file_check;
mod files;
mod hint;
mod load;
mod merge;
mod names;
mod nearest;
mod options;
mod own;
mod probe;
mod read;
mod report;
mod schema;
mod section;
mod setting;
mod shape;
mod tree;
mod value;
mod variables;
mod yaml;

#[cfg(test)]
mod tests;

pub use error::{Error, Mistake};
pub(crate) use files::file_names;
pub(crate) use names::env_form;
pub use options::Loader;
