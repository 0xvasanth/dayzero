//! Incoming requests: routes, and what runs around them.
//!
//! Everything here works on the types of the [`http`] crate. Only `adapters` names a web
//! framework, so changing it changes no route.

pub(crate) mod adapters;
pub mod middleware;
pub mod routes;
