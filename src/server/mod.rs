//! Incoming requests: routes, and what runs around them.
//!
//! Everything here works on the types of the [`http`] crate. Only `adapters` names a web
//! framework, so the same routes run on each of them.

pub mod adapters;
pub mod middleware;
pub mod routes;
