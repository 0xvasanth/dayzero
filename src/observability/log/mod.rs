//! Logging for services: pretty or JSON output, request IDs and work spans.
//!
//! ```no_run
//! let config = dayzero::config::LogConfig { level: "info,my_app=debug".into(), ..Default::default() };
//! dayzero::log::init(&config)?;
//! tracing::info!("ready");
//! # Ok::<(), dayzero::log::InitError>(())
//! ```

pub(crate) mod init;
mod json;
mod work;

pub use init::{InitError, init};
pub(crate) use init::{init_for_errors, init_in_test};
#[cfg(feature = "otel")]
pub(crate) use init::{init_with, parse_setting as parse_filter};
pub use json::CloudJsonLayer;
pub use work::instrument_work;
