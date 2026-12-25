//! Live connections to the services around the app, one folder per capability.
//!
//! A folder is named after what it does, and a file in it after the provider. `providers`
//! holds what several clients of one provider share.

pub mod analytics;
mod ask;
#[cfg(feature = "redis")]
pub mod cache;
pub mod cdn;
mod close;
mod connect;
pub mod database;
pub mod email;
pub mod encryption;
pub mod events;
#[cfg(feature = "http")]
pub mod http;
mod map;
mod missing_feature;
mod named;
mod plan;
pub mod providers;
pub mod queue;
pub mod storage;

pub(crate) use ask::{ask, stop_or_warn};
pub(crate) use close::{close_on, close_own_on};
pub(crate) use connect::{Connected, Planned, Unasked};
pub use map::Clients;
#[allow(unused_imports)] // Not used when every provider is built in.
pub(crate) use missing_feature::missing_feature;
pub use named::{Main, Name, Named};
pub(crate) use plan::{plan, with_named};
