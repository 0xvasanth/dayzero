//! What an app shows about its requests: their id, a log and metrics.

#[cfg(feature = "metrics")]
mod metrics;
mod request_id;
mod request_log;
mod trace_id;

#[cfg(feature = "metrics")]
pub(super) use metrics::http_metrics;
#[cfg(feature = "metrics")]
pub use metrics::metrics_routes;
pub(super) use request_id::request_id;
pub(super) use request_log::request_log;
