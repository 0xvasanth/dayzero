//! Traces that follow one request through every service.

mod error;
mod incoming;
mod init;
mod outgoing;
mod settings;
mod traces;

pub use error::TelemetryError;
pub(crate) use incoming::IncomingRequest;
pub use init::init;
pub(crate) use outgoing::is_active;
pub use outgoing::trace_headers;
pub use traces::Traces;
