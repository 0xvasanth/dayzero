//! What runs around handlers: before them, after them, or instead of them.
//!
//! Every app has the layers of `standard`. The functions here make more of them, for
//! `App::layer` and for `Routes::layer`.

mod error;
mod layer;
mod next;
mod observability;
mod security;
mod standard;
mod traffic;

pub use layer::{IntoLayer, Layer};
pub use next::Next;
#[cfg(feature = "metrics")]
pub use observability::metrics_routes;
pub use security::{ClientIp, body_limit, client_ip, no_store};
pub use traffic::{IdempotencyConfig, Per, RateLimit, idempotency, rate_limit, time_limit};

pub(crate) use standard::inside_the_standard_layers;

/// The address that shows every service in use. `App` answers it, and nothing logs it.
pub(crate) const HEALTH: &str = "/health";
/// The address that says whether this copy can take requests.
pub(crate) const READY: &str = "/health/ready";
