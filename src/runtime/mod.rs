//! What a running process needs, with or without a web framework: health checks, background
//! tasks and a clean stop.

pub(crate) mod attempt;
mod health;
pub(crate) mod panic;
mod retry;
mod shutdown;
mod signals;
mod tasks;
mod timings;

pub use health::{CheckResult, Health, HealthCheck, HealthReport};
#[allow(unused_imports)] // Their callers are all behind features.
pub(crate) use retry::{backoff, retry};
pub use shutdown::Shutdown;
#[allow(unused_imports)] // Only features have something to wait for.
pub(crate) use shutdown::{add, time_to_wait};
pub use timings::ShutdownTimings;
